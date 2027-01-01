@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package com.purrly.app

import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.SystemClock
import android.view.SurfaceView
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.net.toUri
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.Timeline
import androidx.media3.common.VideoSize
import androidx.media3.datasource.ByteArrayDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.datasource.TransferListener
import androidx.media3.exoplayer.DecoderReuseEvaluation
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.LivePlaybackSpeedControl
import androidx.media3.exoplayer.LoadControl
import androidx.media3.exoplayer.Renderer
import androidx.media3.exoplayer.hls.HlsMediaSource
import androidx.media3.exoplayer.mediacodec.MediaCodecInfo
import androidx.media3.exoplayer.mediacodec.MediaCodecSelector
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
import androidx.media3.exoplayer.video.MediaCodecVideoRenderer
import androidx.media3.exoplayer.video.VideoRendererEventListener
import androidx.media3.session.DefaultMediaNotificationProvider
import androidx.media3.session.MediaController
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import androidx.media3.session.SessionToken
import com.google.common.util.concurrent.ListenableFuture
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import uniffi.purrly_ffi.StreamException
import uniffi.purrly_ffi.StreamInfo
import uniffi.purrly_ffi.StreamPlaylist
import uniffi.purrly_ffi.StreamPlaylists
import java.io.IOException
import java.io.InterruptedIOException

/**
 * The stream of a channel in a player with controls of our own. It is closer to
 * what is live than Twitch's player, and can be heard while the phone is locked.
 */
@Composable
fun NativePlayer(
    channel: String, playback: Playback, fullScreen: Boolean, setFullScreen: (Boolean) -> Unit,
    report: (StreamProblem) -> Unit, makesClip: Boolean, makeClip: () -> Unit,
) {
    val context = LocalContext.current
    val stream = remember { StreamPlayer(context.applicationContext, playback) }
    val told by rememberUpdatedState(report)
    var info by remember(channel) { mutableStateOf<StreamInfo?>(null) }
    DisposableEffect(stream) {
        stream.report = { told(it) }
        onDispose { stream.close() }
    }
    val limit = if (Cellular.isUsed) Screen.cellularQualityLimit else Screen.qualityLimit
    LaunchedEffect(Screen.quality, limit) { stream.choose(Screen.quality, limit) }
    LaunchedEffect(channel) { stream.show(channel) }
    LaunchedEffect(channel) {
        while (true) {
            // What is known stays when it cannot be loaded.
            try {
                client.streamInfo(channel)?.let { info = it }
            } catch (_: StreamException) {
            }
            stream.describe(info)
            delay(60_000)
        }
    }
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        AndroidView(
            modifier = Modifier.aspectRatio(stream.ratio),
            factory = { SurfaceView(it).also(stream.player::setVideoSurfaceView) },
            onRelease = { stream.player.clearVideoSurfaceView(it) },
        )
        if (!StreamWindow.isSmall) PlayerControls(stream, channel, info, fullScreen, setFullScreen, makesClip, makeClip)
    }
}

/** Plays the stream of a channel, and keeps it going. */
class StreamPlayer(private val context: Context, private val playback: Playback) : Player.Listener {
    enum class State { LOADING, PLAYING, PAUSED }

    var state by mutableStateOf(State.LOADING)
        private set

    /** Whether [goLive] would get much closer to what is live, such as after a stop. */
    private var lags by mutableStateOf(false)
    val isLive get() = !lags

    /** By how much it would, at each of the last seconds. */
    private val gains = ArrayDeque<Long>()

    /** The heights of the video that the channel has, the best first. Empty until they are known. */
    var qualities by mutableStateOf(emptyList<Int>())
        private set
    val qualityName get() = if (isAuto && qualities.isEmpty()) "Auto" else "${shownQuality}p"

    /** Whether the quality follows the connection. One that the user chose stays. */
    var isAuto by mutableStateOf(true)
        private set

    /** The height of the video, at most. */
    private var quality by mutableIntStateOf(0)

    /** The height that a slow connection has lowered it to, if it has. */
    private var lowered by mutableStateOf<Int?>(null)

    /** When the stream was waited for, a second at a time. */
    private val waited = ArrayDeque<Long>()

    /** Since when it was not. */
    private var steadySince = 0L

    /** How long it has to be steady before a better quality is tried. */
    private var triesAfter = LEAST_STEADY
    private var triedAt = NEVER

    /** The height of the video that is shown, chosen the way the core does. */
    val shownQuality: Int
        get() {
            val limit = lowered ?: quality
            return qualities.firstOrNull { it <= limit } ?: qualities.lastOrNull() ?: limit
        }

    /** Of the width of the video to its height. */
    var ratio by mutableFloatStateOf(16f / 9)
        private set
    val isMuted get() = playback.isMuted
    var report: (StreamProblem) -> Unit = {}

    private val scope = MainScope()
    val player: ExoPlayer
    private val session: MediaSession
    private val controller: ListenableFuture<MediaController>
    private var channel: String? = null
    private var loading: Job? = null
    private var description = MediaMetadata.EMPTY

    /** Since when it is paused. 0 while it is not. */
    private var pausedAt = 0L

    /** Whether an ad was shown at the last look. */
    private var wasAd = false

    /** For how many looks the stream has waited by itself. */
    private var waitedLooks = 0
    private var skippedAt = NEVER

    /** Since when the stream waits, if it does. */
    private var waitsSince = NEVER

    /** When it was last told what is the newest. */
    private var refreshedAt = NEVER

    /** Whether some of the stream was shown since it was loaded. */
    private var hasPlayed = false

    /**
     * Whether some of the stream of this channel was shown. Then it is loaded until it
     * comes back.
     */
    @Volatile
    private var hasShown = false

    /** Whether it went to the newest video since it stopped (see [skipWhileStopped]). */
    private var hasSkipped = false

    /** For how many seconds it has been stopped. */
    private var stopped = 0

    /** Those of the stream that is loaded. */
    @Volatile
    private var playlists: StreamPlaylists? = null

    /** Where the stream goes on after an ad, in seconds. */
    private var liveFrom = 0.0

    private val speed = CatchUpSpeed()
    private val start = HeldStart()

    /** Waits for the newest video while the picture stands still (see [hold]). */
    private var holding: Job? = null

    /** When it last began to play, or to go to the newest video. */
    private var jumpedAt = NEVER

    /** Whether that is why the stream waits, and not a slow connection. */
    private val jumps get() = SystemClock.elapsedRealtime() - jumpedAt < JUMP

    init {
        val sources = DataSource.Factory { StreamSource(playlists) { found -> scope.launch { told(found) } } }
        val sound = AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MOVIE).build()
        player = ExoPlayer.Builder(context, Renderers(context))
            .setMediaSourceFactory(HlsMediaSource.Factory(sources).setLoadErrorHandlingPolicy(Retries { hasShown }))
            .setLivePlaybackSpeedControl(speed)
            .setLoadControl(start)
            // Pauses for calls and other apps, and when headphones are pulled out.
            .setAudioAttributes(sound, true)
            .setHandleAudioBecomingNoisy(true)
            // Goes on while the phone is locked.
            .setWakeMode(C.WAKE_MODE_NETWORK)
            .build()
        player.addListener(this)
        player.volume = if (isMuted) 0f else 1f
        player.playWhenReady = !playback.isPaused
        val open = PendingIntent.getActivity(
            context, 0, Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        // The one of the player that this replaces may not be closed yet.
        session = MediaSession.Builder(context, player).setId("stream ${count++}").setSessionActivity(open).setCallback(Commands).build()
        PlaybackService.session = session
        // This starts the service, which keeps the app awake while something plays.
        val token = SessionToken(context, ComponentName(context, PlaybackService::class.java))
        controller = MediaController.Builder(context, token).buildAsync()
        scope.launch { watch() }
    }

    fun show(channel: String) {
        // Not before, when that of another player may still be closed.
        StreamWindow.pause = player::pause
        if (channel == this.channel) return
        qualities = emptyList()
        // Another one is to be watched, also if this one was paused.
        if (this.channel != null) player.play()
        description = MediaMetadata.Builder().setTitle(channel).setArtist(channel).build()
        this.channel = channel
        lowered = null
        waited.clear()
        triesAfter = LEAST_STEADY
        hasShown = false
        load()
    }

    /** [limit] is for [AUTO_QUALITY]. */
    fun choose(quality: Int, limit: Int) {
        isAuto = quality == AUTO_QUALITY
        this.quality = if (isAuto) limit else quality
        triesAfter = LEAST_STEADY
        change(null)
    }

    /** For the lock screen. */
    fun describe(info: StreamInfo?) {
        description = MediaMetadata.Builder()
            .setTitle(info?.title?.ifEmpty { null } ?: channel)
            .setArtist(info?.name ?: channel)
            .setArtworkUri(info?.avatar?.toUri())
            .build()
        val item = player.currentMediaItem ?: return
        if (item.mediaMetadata != description) {
            player.replaceMediaItem(0, item.buildUpon().setMediaMetadata(description).build())
        }
    }

    fun togglePlaying() {
        if (state == State.PAUSED) player.play() else player.pause()
    }

    fun toggleSound() {
        playback.isMuted = !isMuted
        player.volume = if (isMuted) 0f else 1f
    }

    /** How many seconds the stream is behind what happens. `null` in an ad. */
    fun secondsBehind(): Double? {
        val timeline = player.currentTimeline
        if (state == State.LOADING || timeline.isEmpty || isAd()) return null
        val start = timeline.getWindow(player.currentMediaItemIndex, Timeline.Window()).windowStartTimeMs
        if (start == C.TIME_UNSET) return null
        return playlists?.delay((start + player.currentPosition).toULong())
    }

    /** Goes to the newest video. */
    fun goLive() {
        pausedAt = 0
        wasAd = false
        forgetGains()
        val isIdle = player.playbackState == Player.STATE_IDLE
        // It goes on loading in a pause, but not in a long one.
        if (isIdle || player.totalBufferedDuration < gain()) {
            hold()
            hasSkipped = true
            player.seekToDefaultPosition()
        } else if (holding == null) {
            if (player.playbackState == Player.STATE_BUFFERING) hold() else skipLoaded()
        }
        if (isIdle) player.prepare()
        player.play()
    }

    /** Goes to the newest video that is loaded, without a stop. */
    private fun skipLoaded() {
        val spare = spare()
        if (spare <= LEAST_SKIP) return
        skippedAt = SystemClock.elapsedRealtime()
        player.seekTo(player.currentPosition + spare)
    }

    /** How much more is loaded than it takes to go on without a stop, in milliseconds. */
    private fun spare() = player.totalBufferedDuration - speed.reserve

    /**
     * Lets the picture stand still until the newest video is loaded, and goes there.
     * The player itself would begin further behind. [hasStopped] is for when the
     * stream stopped by itself: then it may take longer to load enough.
     */
    private fun hold(hasStopped: Boolean = false) {
        endHold()
        start.isHeld = true
        if (!hasStopped) jumpedAt = SystemClock.elapsedRealtime()
        holding = scope.launch {
            // How much was loaded at each look.
            val loaded = ArrayList<Long>()
            do {
                delay(LOOK)
                loaded += player.totalBufferedDuration
            } while (!isAd() && !hasNewest(loaded, hasStopped))
            holding = null
            start.isHeld = false
            // An ad is to be shown in full.
            if (!isAd()) skipLoaded()
        }
    }

    private fun endHold() {
        holding?.cancel()
        holding = null
        start.isHeld = false
    }

    private fun hasNewest(loaded: List<Long>, hasStopped: Boolean): Boolean {
        val ahead = loaded.last()
        // Twitch offers no more than two parts, mostly of two seconds, after the
        // place where the player begins.
        if (!hasStopped && (ahead >= 3500 || loaded.size >= 2000 / LOOK && ahead >= 2000)) return true
        if (hasStopped) {
            // A slow connection may never load all that was missed.
            if (loaded.count { it >= speed.reserve } > LONGEST_CATCH_UP / LOOK) return true
            // The video may come before it is known that there is newer one.
            if (refreshedAt < waitsSince || SystemClock.elapsedRealtime() - refreshedAt > FRESH) return false
            if (missing() > MOST_MISSING) return false
        }
        // What is new loads only as fast as it is made.
        val looks = 6
        return loaded.size > looks && ahead - loaded[loaded.size - 1 - looks] < 900 && spare() >= 0
    }

    fun close() {
        scope.cancel()
        StreamWindow.plays = false
        StreamWindow.pause = {}
        MediaController.releaseFuture(controller)
        PlaybackService.end(session)
        session.release()
        player.release()
    }

    /**
     * Loads the stream, after [wait] milliseconds. What was shown already is tried
     * until it comes back. The player keeps waiting for the old one meanwhile, as the
     * system may stop the app in the background when it does not.
     */
    private fun load(wait: Long = 0) {
        val channel = channel ?: return
        loading?.cancel()
        if (!hasShown) clear()
        loading = scope.launch {
            delay(wait)
            val address = try {
                findAddress(channel)
            } catch (error: StreamException) {
                clear()
                fail(if (error is StreamException.Offline) StreamProblem.OFFLINE else StreamProblem.FAILED)
                return@launch
            }
            // The old one went on by itself.
            if (player.isPlaying) return@launch
            clear()
            player.setMediaItem(MediaItem.Builder().setUri(address).setMediaMetadata(description).build())
            if (player.playWhenReady) hold()
            player.prepare()
        }
    }

    private suspend fun findAddress(channel: String): String {
        var wait = FIRST_RETRY
        while (true) {
            try {
                // Without a login on the website, which the app does not have.
                return client.streamAddress(channel, TwitchPage.token())
            } catch (error: StreamException) {
                if (error is StreamException.Offline || !hasShown) throw error
            }
            delay(wait)
            wait = minOf(2 * wait, LAST_RETRY)
        }
    }

    private fun clear() {
        endHold()
        player.stop()
        player.clearMediaItems()
        wasAd = false
        pausedAt = if (player.playWhenReady) 0 else SystemClock.elapsedRealtime()
        hasPlayed = false
        forgetGains()
        playlists = client.streamPlaylists((lowered ?: quality).toUInt(), true)
        liveFrom = 0.0
        update()
    }

    private fun told(playlist: StreamPlaylist) {
        if (playlist.qualities.isNotEmpty()) qualities = playlist.qualities.map { it.toInt() }
        liveFrom = playlist.liveFrom
    }

    private fun fail(problem: StreamProblem) {
        loading?.cancel()
        StreamWindow.plays = false
        report(problem)
    }

    /**
     * Notes a second of waiting. After many of them in a short time, takes the
     * next lower quality, if there is one.
     */
    private fun lowerIfSlow() {
        if (!isAuto) return
        val now = SystemClock.elapsedRealtime()
        waited.addLast(now)
        while (now - waited.first() > SLOW_WITHIN) waited.removeFirst()
        val isTried = now - triedAt <= SLOW_WITHIN
        if (waited.size < if (isTried) SLOW_SECONDS_TRIED else SLOW_SECONDS) return
        val next = qualities.firstOrNull { it < shownQuality } ?: return
        if (isTried) triesAfter = minOf(2 * triesAfter, MOST_STEADY)
        change(next)
    }

    /**
     * Tries the next better quality, up to the limit, after a while without
     * waiting. When that fails, the next try is later.
     */
    private fun raiseIfSteady() {
        val now = SystemClock.elapsedRealtime()
        if (lowered == null || now - steadySince < triesAfter) return
        val next = qualities.lastOrNull { it > shownQuality && it <= quality }
        val isBest = next == qualities.firstOrNull { it <= quality }
        change(if (isBest) null else next)
        triedAt = now
    }

    /**
     * The stream goes on with the other quality in some seconds, without a stop.
     * Loaded again, it could begin with an ad.
     */
    private fun change(lowered: Int?) {
        this.lowered = lowered
        waited.clear()
        triedAt = NEVER
        steadySince = SystemClock.elapsedRealtime()
        playlists?.setHeight((lowered ?: quality).toUInt())
    }

    /** Loads the stream again when it stops for long. */
    private suspend fun watch() {
        var loaded = 0L
        while (true) {
            repeat((1000 / LOOK).toInt()) {
                delay(LOOK)
                look()
            }
            val waits = player.playWhenReady && player.playbackState == Player.STATE_BUFFERING
            val ahead = player.totalBufferedDuration
            // A quality that the user chose may load slowly, and would begin anew.
            stopped = if (waits && (isAuto || ahead <= loaded)) stopped + 1 else 0
            loaded = ahead
            // No quality helps when the connection is gone.
            val loadsAgain = loading?.isActive == true
            if (waits) {
                if (!jumps && !loadsAgain) lowerIfSlow()
            } else if (player.isPlaying) {
                noteGain()
                raiseIfSteady()
            }
            if (!player.isPlaying) steadySince = SystemClock.elapsedRealtime()
            if (stopped < 8 || loadsAgain) continue
            stopped = 0
            // Tells also whether the channel is still live.
            load()
        }
    }

    /**
     * Gets close to what is live while the picture stands still anyway: after a stop,
     * and where an ad ends. At another time it would be a jump.
     */
    private fun look() {
        val isAd = isAd()
        if (player.isPlaying) {
            waitedLooks = 0
            if (wasAd && !isAd) goLive()
            wasAd = isAd
            // An ad is to be shown in full.
            speed.rests = isAd
            return
        }
        val waits = player.playWhenReady && player.playbackState == Player.STATE_BUFFERING
        // A jump makes it wait for a moment, too.
        val jumped = SystemClock.elapsedRealtime() - skippedAt < 1500
        if (!waits || !hasPlayed || holding != null || isAd || jumped) {
            waitedLooks = 0
        } else if (++waitedLooks > 4) {
            waitedLooks = 0
            hold(hasStopped = true)
        }
    }

    private fun isAd(): Boolean {
        if (player.currentTimeline.isEmpty) return false
        val period = player.currentTimeline.getPeriod(player.currentPeriodIndex, Timeline.Period())
        return player.currentPosition - period.positionInWindowMs < liveFrom * 1000
    }

    /**
     * Leaves out what was missed when the stream has stopped for long. Only once at
     * each stop: on a slow connection the newest would never be loaded before there
     * is a newer one.
     */
    private fun skipWhileStopped() {
        val waits = player.playWhenReady && player.playbackState == Player.STATE_BUFFERING
        if (!waits || !hasPlayed || hasSkipped || gain() < LEAST_GAIN || isAd()) return
        hasSkipped = true
        stopped = 0
        forgetGains()
        // Also after a pause, which is no stop.
        hold(hasStopped = !jumps)
        player.seekToDefaultPosition()
    }

    /** What is the newest changes with it. */
    override fun onTimelineChanged(timeline: Timeline, reason: Int) {
        if (reason == Player.TIMELINE_CHANGE_REASON_SOURCE_UPDATE) refreshedAt = SystemClock.elapsedRealtime()
        skipWhileStopped()
    }

    /** How much further the newest place to begin at is, in milliseconds. */
    private fun gain(): Long {
        val timeline = player.currentTimeline
        if (timeline.isEmpty) return 0
        return timeline.getWindow(player.currentMediaItemIndex, Timeline.Window()).defaultPositionMs - player.currentPosition
    }

    /** How much of the video that Twitch offers is not loaded yet, in milliseconds. */
    private fun missing(): Long {
        val timeline = player.currentTimeline
        if (timeline.isEmpty) return 0
        val end = timeline.getWindow(player.currentMediaItemIndex, Timeline.Window()).durationMs
        return if (end == C.TIME_UNSET) 0 else end - player.currentPosition - player.totalBufferedDuration
    }

    /** That place moves by a whole part at a time, so the least of some seconds counts. */
    private fun noteGain() {
        gains.addLast(gain())
        if (gains.size > GAINS) gains.removeFirst()
        if (gains.size == GAINS) lags = gains.min() > if (lags) LEAST_GAIN / 2 else LEAST_GAIN
    }

    private fun forgetGains() {
        gains.clear()
        lags = false
    }

    private fun update() {
        state = when {
            !player.playWhenReady -> State.PAUSED
            player.isPlaying -> State.PLAYING
            // Such as for a call.
            player.playbackSuppressionReason != Player.PLAYBACK_SUPPRESSION_REASON_NONE -> State.PAUSED
            else -> State.LOADING
        }
        if (player.isPlaying) {
            hasPlayed = true
            hasShown = true
            hasSkipped = false
        }
        StreamWindow.plays = player.playWhenReady && player.mediaItemCount > 0
    }

    override fun onIsPlayingChanged(isPlaying: Boolean) = update()

    override fun onPlaybackStateChanged(state: Int) {
        if (state == Player.STATE_BUFFERING) waitsSince = SystemClock.elapsedRealtime()
        update()
        if (state == Player.STATE_ENDED) load() else skipWhileStopped()
    }

    /** Also for the buttons of the lock screen, the small window and headphones. */
    override fun onPlayWhenReadyChanged(plays: Boolean, reason: Int) {
        update()
        if (!plays) {
            endHold()
            pausedAt = SystemClock.elapsedRealtime()
            playback.isPaused = reason == Player.PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST
            return
        }
        playback.isPaused = false
        jumpedAt = SystemClock.elapsedRealtime()
        if (pausedAt == 0L) return
        val pause = SystemClock.elapsedRealtime() - pausedAt
        pausedAt = 0
        if (player.mediaItemCount == 0) return
        // An ad is to be shown in full. Where it ends, `look` goes to the newest video.
        if (isAd() && pause < LONGEST_PAUSE) return
        // To load something newer would take longer than such a pause.
        if (pause <= SHORT_PAUSE) skipLoaded() else goLive()
    }

    override fun onVideoSizeChanged(size: VideoSize) {
        if (size.width > 0 && size.height > 0) ratio = size.width * size.pixelWidthHeightRatio / size.height
    }

    override fun onPlayerError(error: PlaybackException) {
        when {
            // It was paused, or stopped, for longer than Twitch offers the video.
            error.errorCode == PlaybackException.ERROR_CODE_BEHIND_LIVE_WINDOW -> {
                if (player.playWhenReady) hold()
                player.seekToDefaultPosition()
                player.prepare()
            }
            generateSequence<Throwable>(error) { it.cause }.any { it is OfflineException } -> fail(StreamProblem.OFFLINE)
            hasPlayed -> load()
            hasShown -> load(LAST_RETRY)
            else -> fail(StreamProblem.FAILED)
        }
    }

    private companion object {
        /**
         * Twitch offers about the last half minute, of which the player is some
         * seconds behind already. What was paused for longer may be gone.
         */
        const val LONGEST_PAUSE = 15_000L
        const val SHORT_PAUSE = 2000L

        /** A connection that makes the stream wait this long within that time is too slow. */
        const val SLOW_SECONDS = 5
        const val SLOW_WITHIN = 60_000L

        /** While a better quality is tried. */
        const val SLOW_SECONDS_TRIED = 3
        const val LEAST_STEADY = 3 * 60_000L
        const val MOST_STEADY = 30 * 60_000L
        const val NEVER = -SLOW_WITHIN - 1

        const val GAINS = 5
        const val LEAST_GAIN = 2000L

        /** In milliseconds, as the next. Less is not worth a jump. */
        const val LEAST_SKIP = 500L
        const val FRESH = 4000L

        /** A little more than the part that is still being made. */
        const val MOST_MISSING = 2500L
        const val LONGEST_CATCH_UP = 3000L
        const val LOOK = 100L

        /** How long a jump may take, which is no sign of a slow connection. */
        const val JUMP = 2500L

        /** How long to wait before the stream is loaded again, longer each time. */
        const val FIRST_RETRY = 1000L
        const val LAST_RETRY = 10_000L

        /** How many there were. */
        var count = 0
    }
}

/** Starts to play once enough is loaded, but not while it is held. */
private class HeldStart : DefaultLoadControl() {
    /** Read on the thread of the player. */
    @Volatile
    var isHeld = false

    override fun shouldStartPlayback(parameters: LoadControl.Parameters) =
        !isHeld && super.shouldStartPlayback(parameters)
}

/**
 * Plays a little faster until no more is loaded than it takes to go on without a
 * stop, which is as close to what is live as the connection allows. The times in
 * the stream would not tell how close that is: some are minutes off.
 */
private class CatchUpSpeed : LivePlaybackSpeedControl {
    /** Whether to leave the stream where it is. */
    @Volatile
    var rests = false

    /** What has to be loaded at any time, in microseconds like the rest. More after a stop. */
    @Volatile
    private var needed = LEAST

    /** What to leave loaded after a jump, in milliseconds: the next part may just have begun. */
    val reserve get() = minOf(needed / 1000 + 1000, 3500L)
    private var changedAt = 0L
    private var isFaster = false

    /** What was loaded and when, of the last seconds, each less than those after it. */
    private val lows = ArrayDeque<Pair<Long, Long>>()

    override fun getAdjustedPlaybackSpeed(liveOffsetUs: Long, bufferedDurationUs: Long): Float {
        val now = SystemClock.elapsedRealtime()
        while (lows.isNotEmpty() && lows.last().second >= bufferedDurationUs) lows.removeLast()
        lows.addLast(now to bufferedDurationUs)
        while (now - lows.first().first > WITHIN) lows.removeFirst()
        if (needed > LEAST && now - changedAt > EASES_AFTER) {
            needed -= STEP
            changedAt = now
        }
        val spare = lows.first().second - needed
        isFaster = !rests && spare > if (isFaster) 0 else TOLERATED
        return if (isFaster) FASTER else 1f
    }

    override fun notifyRebuffer() {
        needed = minOf(needed + STEP, MOST)
        changedAt = SystemClock.elapsedRealtime()
        lows.clear()
    }

    override fun getTargetLiveOffsetUs() = C.TIME_UNSET
    override fun setLiveConfiguration(liveConfiguration: MediaItem.LiveConfiguration) {}
    override fun setTargetLiveOffsetOverrideUs(liveOffsetUs: Long) {}

    private companion object {
        const val FASTER = 1.05f
        /** Less would not last through the hiccups of a usual Wi-Fi. */
        const val LEAST = 2_000_000L
        const val MOST = 3_000_000L
        const val STEP = 500_000L
        const val TOLERATED = 300_000L

        /** Longer than most parts of a stream take to load. In milliseconds, as the next. */
        const val WITHIN = 5000L
        const val EASES_AFTER = 10 * 60_000L
    }
}

/**
 * Takes a new decoder for another quality. Some do not notice that the size of the
 * video changed, and draw the new one into a corner of the old.
 */
private class Renderers(context: Context) : DefaultRenderersFactory(context) {
    override fun buildVideoRenderers(
        context: Context, extensionRendererMode: Int, mediaCodecSelector: MediaCodecSelector,
        enableDecoderFallback: Boolean, eventHandler: Handler, eventListener: VideoRendererEventListener,
        allowedVideoJoiningTimeMs: Long, out: ArrayList<Renderer>,
    ) {
        val builder = MediaCodecVideoRenderer.Builder(context)
            .setCodecAdapterFactory(codecAdapterFactory)
            .setMediaCodecSelector(mediaCodecSelector)
            .setAllowedJoiningTimeMs(allowedVideoJoiningTimeMs)
            .setEnableDecoderFallback(enableDecoderFallback)
            .setEventHandler(eventHandler)
            .setEventListener(eventListener)
            .setMaxDroppedFramesToNotify(MAX_DROPPED_VIDEO_FRAME_COUNT_TO_NOTIFY)
        out += object : MediaCodecVideoRenderer(builder) {
            override fun canReuseCodec(info: MediaCodecInfo, old: Format, new: Format, isBypassed: Boolean) =
                if (old.width == new.width && old.height == new.height) super.canReuseCodec(info, old, new, isBypassed)
                else DecoderReuseEvaluation(
                    info.name, old, new, DecoderReuseEvaluation.REUSE_RESULT_NO,
                    DecoderReuseEvaluation.DISCARD_REASON_VIDEO_RESOLUTION_CHANGED,
                )
        }
    }
}

private class OfflineException : IOException("offline")

/** There is no use in trying again when the channel is offline. */
private class Retries(private val goesOn: () -> Boolean) : DefaultLoadErrorHandlingPolicy() {
    /** Once the stream was shown, the player waits until the connection is back. */
    override fun getMinimumLoadableRetryCount(dataType: Int) =
        if (goesOn()) Int.MAX_VALUE else super.getMinimumLoadableRetryCount(dataType)

    override fun getRetryDelayMsFor(info: LoadErrorHandlingPolicy.LoadErrorInfo): Long =
        if (info.exception is OfflineException) C.TIME_UNSET else super.getRetryDelayMsFor(info)
}

/**
 * Gives the player the playlists from the core. The video itself is loaded from
 * where they say. Used on the threads of the player.
 */
private class StreamSource(private val playlists: StreamPlaylists?, private val found: (StreamPlaylist) -> Unit) : DataSource {
    private val video = DefaultHttpDataSource.Factory().setAllowCrossProtocolRedirects(false).createDataSource()
    private var current: DataSource = video

    override fun addTransferListener(listener: TransferListener) = video.addTransferListener(listener)

    override fun open(spec: DataSpec): Long {
        current = if (spec.uri.scheme == "purrly") playlist(spec.uri) else video
        return current.open(spec)
    }

    private fun playlist(address: Uri): DataSource {
        try {
            val playlist = runBlocking { playlists?.load(address.toString()) } ?: throw IOException("nothing is loaded")
            found(playlist)
            return ByteArrayDataSource(playlist.text.toByteArray())
        } catch (error: StreamException) {
            throw if (error is StreamException.Offline) OfflineException() else IOException(error)
        } catch (_: InterruptedException) {
            throw InterruptedIOException()
        }
    }

    override fun read(buffer: ByteArray, offset: Int, length: Int) = current.read(buffer, offset, length)
    override fun getUri(): Uri? = current.uri
    override fun getResponseHeaders(): Map<String, List<String>> = current.responseHeaders
    override fun close() = current.close()
}

/** There is nothing to skip to. */
private object Commands : MediaSession.Callback {
    override fun onConnect(session: MediaSession, controller: MediaSession.ControllerInfo): MediaSession.ConnectionResult {
        val offered = MediaSession.ConnectionResult.DEFAULT_PLAYER_COMMANDS.buildUpon().removeAll(
            Player.COMMAND_SEEK_TO_PREVIOUS, Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM, Player.COMMAND_SEEK_TO_NEXT,
            Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM, Player.COMMAND_SEEK_BACK, Player.COMMAND_SEEK_FORWARD,
            Player.COMMAND_SEEK_IN_CURRENT_MEDIA_ITEM, Player.COMMAND_SEEK_TO_MEDIA_ITEM,
        ).build()
        return MediaSession.ConnectionResult.AcceptedResultBuilder(session, controller).setAvailablePlayerCommands(offered).build()
    }
}

/**
 * Shows the stream on the lock screen, and lets it be heard while the app is not
 * on the screen.
 */
class PlaybackService : MediaSessionService() {
    override fun onCreate() {
        super.onCreate()
        running = this
        setMediaNotificationProvider(
            DefaultMediaNotificationProvider.Builder(this).build().apply { setSmallIcon(R.drawable.watching) },
        )
    }

    override fun onGetSession(controller: MediaSession.ControllerInfo): MediaSession? = session

    /** The user closed the app. */
    override fun onTaskRemoved(rootIntent: Intent?) = pauseAllPlayersAndStopSelf()

    override fun onDestroy() {
        running = null
        super.onDestroy()
    }

    companion object {
        /** That of the stream on the screen. */
        var session: MediaSession? = null
        private var running: PlaybackService? = null

        fun end(ended: MediaSession) {
            running?.removeSession(ended)
            // Another stream may have begun already.
            if (session !== ended) return
            session = null
            running?.stopSelf()
        }
    }
}
