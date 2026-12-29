@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package com.purrly.app

import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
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
import androidx.compose.runtime.mutableLongStateOf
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
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.VideoSize
import androidx.media3.datasource.ByteArrayDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.datasource.TransferListener
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.hls.HlsMediaSource
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy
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
    LaunchedEffect(channel, Screen.quality) { stream.show(channel, Screen.quality) }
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

    /** How long the user's pauses have put the stream behind, in milliseconds. */
    private var delayed by mutableLongStateOf(0)
    val isBehind get() = delayed > 0

    /** The heights of the video that the channel has, the best first. Empty until they are known. */
    var qualities by mutableStateOf(emptyList<Int>())
        private set
    private var quality by mutableIntStateOf(0)

    /** The height of the video that is shown, chosen the way the core does. */
    val shownQuality get() = qualities.firstOrNull { it <= quality } ?: qualities.lastOrNull() ?: quality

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

    /** Whether some of the stream was shown since it was loaded. */
    private var hasPlayed = false

    init {
        val sources = DataSource.Factory { StreamSource(quality) { found -> scope.launch { qualities = found } } }
        val sound = AudioAttributes.Builder().setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_MOVIE).build()
        player = ExoPlayer.Builder(context)
            .setMediaSourceFactory(HlsMediaSource.Factory(sources).setLoadErrorHandlingPolicy(Retries()))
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

    fun show(channel: String, quality: Int) {
        // Not before, when that of another player may still be closed.
        StreamWindow.pause = player::pause
        if (channel == this.channel && quality == this.quality) return
        if (channel != this.channel) {
            qualities = emptyList()
            // Another one is to be watched, also if this one was paused.
            if (this.channel != null) player.play()
        }
        if (channel != this.channel) description = MediaMetadata.Builder().setTitle(channel).setArtist(channel).build()
        this.channel = channel
        this.quality = quality
        load()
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

    /** Goes to the newest video. */
    fun goLive() {
        delayed = 0
        pausedAt = 0
        player.seekToDefaultPosition()
        if (player.playbackState == Player.STATE_IDLE) player.prepare()
        player.play()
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

    private fun load() {
        val channel = channel ?: return
        loading?.cancel()
        player.stop()
        player.clearMediaItems()
        delayed = 0
        pausedAt = if (player.playWhenReady) 0 else SystemClock.elapsedRealtime()
        hasPlayed = false
        update()
        loading = scope.launch {
            try {
                // Without a login on the website, which the app does not have.
                val address = client.streamAddress(channel, TwitchPage.token())
                // At its own speed, however far it is behind.
                val live = MediaItem.LiveConfiguration.Builder().setMinPlaybackSpeed(1f).setMaxPlaybackSpeed(1f).build()
                val item = MediaItem.Builder().setUri(address).setLiveConfiguration(live).setMediaMetadata(description)
                player.setMediaItem(item.build())
                player.prepare()
            } catch (error: StreamException) {
                fail(if (error is StreamException.Offline) StreamProblem.OFFLINE else StreamProblem.FAILED)
            }
        }
    }

    private fun fail(problem: StreamProblem) {
        StreamWindow.plays = false
        report(problem)
    }

    /** Loads the stream again when it stops for long. */
    private suspend fun watch() {
        var stopped = 0
        while (true) {
            delay(1000)
            val waits = player.playWhenReady && player.playbackState == Player.STATE_BUFFERING
            stopped = if (waits) stopped + 1 else 0
            if (stopped < 8) continue
            stopped = 0
            // Tells also whether the channel is still live.
            load()
        }
    }

    private fun update() {
        state = when {
            !player.playWhenReady -> State.PAUSED
            player.isPlaying -> State.PLAYING
            // Such as for a call.
            player.playbackSuppressionReason != Player.PLAYBACK_SUPPRESSION_REASON_NONE -> State.PAUSED
            else -> State.LOADING
        }
        if (player.isPlaying) hasPlayed = true
        StreamWindow.plays = player.playWhenReady && player.mediaItemCount > 0
    }

    override fun onIsPlayingChanged(isPlaying: Boolean) = update()

    override fun onPlaybackStateChanged(state: Int) {
        update()
        if (state == Player.STATE_ENDED) load()
    }

    /** Also for the buttons of the lock screen, the small window and headphones. */
    override fun onPlayWhenReadyChanged(plays: Boolean, reason: Int) {
        update()
        if (!plays) {
            pausedAt = SystemClock.elapsedRealtime()
            playback.isPaused = reason == Player.PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST
            return
        }
        val pausedByUser = playback.isPaused
        playback.isPaused = false
        if (pausedAt == 0L) return
        val pause = SystemClock.elapsedRealtime() - pausedAt
        pausedAt = 0
        if (player.mediaItemCount == 0) return
        if (pausedByUser && delayed + pause < LONGEST_DELAY) delayed += pause else if (pausedByUser || pause > 2000) goLive()
    }

    override fun onVideoSizeChanged(size: VideoSize) {
        if (size.width > 0 && size.height > 0) ratio = size.width * size.pixelWidthHeightRatio / size.height
    }

    override fun onPlayerError(error: PlaybackException) {
        when {
            // It was paused, or stopped, for longer than Twitch offers the video.
            error.errorCode == PlaybackException.ERROR_CODE_BEHIND_LIVE_WINDOW -> {
                delayed = 0
                player.seekToDefaultPosition()
                player.prepare()
            }
            generateSequence<Throwable>(error) { it.cause }.any { it is OfflineException } -> fail(StreamProblem.OFFLINE)
            hasPlayed -> load()
            else -> fail(StreamProblem.FAILED)
        }
    }

    private companion object {
        /**
         * Twitch offers about the last half minute, of which the player is some
         * seconds behind already.
         */
        const val LONGEST_DELAY = 15_000L

        /** How many there were. */
        var count = 0
    }
}

private class OfflineException : IOException("offline")

/** There is no use in trying again when the channel is offline. */
private class Retries : DefaultLoadErrorHandlingPolicy() {
    override fun getRetryDelayMsFor(info: LoadErrorHandlingPolicy.LoadErrorInfo): Long =
        if (info.exception is OfflineException) C.TIME_UNSET else super.getRetryDelayMsFor(info)
}

/**
 * Gives the player the playlists from the core. The video itself is loaded from
 * where they say. Used on the threads of the player.
 */
private class StreamSource(private val quality: Int, private val found: (List<Int>) -> Unit) : DataSource {
    private val video = DefaultHttpDataSource.Factory().setAllowCrossProtocolRedirects(false).createDataSource()
    private var current: DataSource = video

    override fun addTransferListener(listener: TransferListener) = video.addTransferListener(listener)

    override fun open(spec: DataSpec): Long {
        current = if (spec.uri.scheme == "purrly") playlist(spec.uri) else video
        return current.open(spec)
    }

    private fun playlist(address: Uri): DataSource {
        try {
            val playlist = runBlocking { client.streamPlaylist(address.toString(), quality.toUInt()) }
            if (playlist.qualities.isNotEmpty()) found(playlist.qualities.map { it.toInt() })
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
        return MediaSession.ConnectionResult.AcceptedResultBuilder(session).setAvailablePlayerCommands(offered).build()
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
