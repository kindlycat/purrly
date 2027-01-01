package com.purrly.app

import android.annotation.SuppressLint
import android.content.Context
import android.net.Uri
import android.os.Message
import android.view.View
import android.view.ViewGroup
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.LifecycleStartEffect
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import kotlinx.coroutines.delay
import uniffi.purrly_ffi.StreamException

private const val HOST = "player.twitch.tv"

/**
 * Twitch's player. `showsDelay` is only for the styled one. `plays` is told when the
 * video starts, `restart` asks for a new player after its process ended.
 */
@Composable
fun WebPlayer(
    channel: String, styled: Boolean, showsDelay: Boolean, fullScreen: Boolean, setFullScreen: (Boolean) -> Unit,
    report: (StreamProblem) -> Unit, plays: () -> Unit, restart: () -> Unit,
) {
    val context = LocalContext.current
    val player = remember { PlayerPage(context, styled, showsDelay) }
    val setFull by rememberUpdatedState(setFullScreen)
    player.setFullScreen = { setFull(it) }
    player.failed = { report(StreamProblem.FAILED) }
    player.plays = plays
    player.ended = restart
    LaunchedEffect(channel) { player.show(channel) }
    LaunchedEffect(channel, player.stands) {
        if (player.stands == 0) return@LaunchedEffect
        // The stream stopped by itself, maybe for good. The page does not tell.
        val isOver = try {
            client.streamInfo(channel) == null
        } catch (_: StreamException) {
            false
        }
        if (!isOver || player.stands == 0) return@LaunchedEffect
        player.isOver()
        report(StreamProblem.OFFLINE)
    }
    LaunchedEffect(fullScreen) { if (!fullScreen) player.leaveFullScreen() }
    LifecycleStartEffect(player) {
        player.cameBack()
        onStopOrDispose { player.left() }
    }
    // A web view would paint its black beyond its bounds.
    AndroidView(modifier = Modifier.fillMaxSize().clipToBounds(), factory = { player.web }, onRelease = { player.close() })
    player.whole?.let { whole ->
        // Twitch's own full screen.
        key(whole) { AndroidView(modifier = Modifier.fillMaxSize().clipToBounds().background(Color.Black), factory = { whole }) }
    }
    // Twitch's player has no button for it. Shown for a while after a tap, like the
    // buttons of the player.
    var shown by remember { mutableStateOf(false) }
    LaunchedEffect(player.taps) {
        if (player.taps == 0) return@LaunchedEffect
        shown = true
        delay(4000)
        shown = false
    }
    val shrink = StreamWindow.shrink ?: return
    Box(Modifier.fillMaxSize()) {
        AnimatedVisibility(
            shown && !StreamWindow.isSmall, Modifier.align(Alignment.TopEnd).padding(4.dp), enter = fadeIn(), exit = fadeOut(),
        ) {
            IconButton(onClick = shrink, Modifier.background(Color.Black.copy(alpha = 0.5f), CircleShape)) {
                Icon(painterResource(R.drawable.small_window), "Picture in picture", tint = Color.White)
            }
        }
    }
}

@SuppressLint("SetJavaScriptEnabled")
private class PlayerPage(private val context: Context, styled: Boolean, showsDelay: Boolean) {
    val web = WebView(context)
    var setFullScreen: (Boolean) -> Unit = {}
    var failed: () -> Unit = {}
    var ended: () -> Unit = {}
    var plays: () -> Unit = {}

    /** What Twitch shows in full screen. */
    var whole by mutableStateOf<View?>(null)
        private set
    private var leaveWhole: WebChromeClient.CustomViewCallback? = null

    /** Counts the taps, and the times that the video started. */
    var taps by mutableIntStateOf(0)
        private set

    /** Counts how often the picture was found to stand still since the video started. */
    var stands by mutableIntStateOf(0)
        private set
    private var channel: String? = null
    private var playing = false
        set(new) {
            field = new
            StreamWindow.plays = new
        }

    /** Whether to go on playing when the app is back. */
    private var resumes = false

    /** A window that the player opened, until it is known what it leads to. */
    private var blank: WebView? = null

    init {
        // Without it, the page gets a height of 0, and so does the player in it.
        web.layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        web.setBackgroundColor(android.graphics.Color.BLACK)
        web.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            mediaPlaybackRequiresUserGesture = false
            // For links that open a window of their own.
            setSupportMultipleWindows(true)
            javaScriptCanOpenWindowsAutomatically = true
            allowFileAccess = false
            allowContentAccess = false
        }
        web.webViewClient = Client()
        web.webChromeClient = Chrome()
        val origins = setOf("https://$HOST")
        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
            WebViewCompat.addWebMessageListener(web, "purrly", origins) { _, message, _, isMainFrame, _ ->
                if (isMainFrame) message.data?.let(::heard)
            }
        }
        if (WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)) {
            WebViewCompat.addDocumentStartJavaScript(web, EVENTS, origins)
            if (styled) WebViewCompat.addDocumentStartJavaScript(web, "{$playerStyle}", origins)
            if (styled && showsDelay) WebViewCompat.addDocumentStartJavaScript(web, playerDelay, origins)
        }
    }

    fun show(channel: String) {
        // Not before, when that of another player may still be closed.
        StreamWindow.pause = {
            resumes = false
            run("document.querySelector('video')?.pause()")
        }
        if (channel == this.channel) return
        this.channel = channel
        playing = false
        stands = 0
        val address = Uri.Builder().scheme("https").authority(HOST).path("/")
            .appendQueryParameter("channel", channel)
            .appendQueryParameter("muted", "false")
            .appendQueryParameter("parent", "localhost")
        web.loadUrl(address.build().toString())
    }

    private fun heard(event: String) {
        if (event == "tap") {
            taps++
            return
        }
        if (event == "stands") {
            stands++
            return
        }
        val started = event == "playing"
        if (started && !playing) taps++
        playing = started
        if (!started) return
        stands = 0
        plays()
    }

    /** The channel is no longer live. */
    fun isOver() {
        playing = false
    }

    /** The app is no longer on the screen, where the page cannot go on. */
    fun left() {
        resumes = playing
        web.onPause()
    }

    fun cameBack() {
        web.onResume()
        if (resumes) run("document.querySelector('video')?.play().catch(() => {})")
        resumes = false
    }

    fun leaveFullScreen() {
        leaveWhole?.onCustomViewHidden()
        leaveWhole = null
        whole = null
    }

    fun close() {
        leaveFullScreen()
        playing = false
        StreamWindow.pause = {}
        blank?.destroy()
        web.stopLoading()
        (web.parent as? ViewGroup)?.removeView(web)
        web.destroy()
    }

    private fun run(script: String) = web.evaluateJavascript("$script; null", null)

    /** Pages of Twitch open over the app, other sites in the browser. */
    private fun open(url: Uri) {
        if (url.scheme != "https") return
        val host = url.host?.lowercase().orEmpty()
        if (host == "twitch.tv" || host.endsWith(".twitch.tv")) {
            TwitchPage.show(context, url.toString())
        } else {
            openLink(context, url.toString())
        }
    }

    private inner class Client : WebViewClient() {
        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
            if (!request.isForMainFrame || request.url.host == HOST) return false
            open(request.url)
            return true
        }

        override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) {
            if (request.isForMainFrame) failed()
        }

        /** The system may end the player when memory is short. */
        override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
            ended()
            return true
        }
    }

    private inner class Chrome : WebChromeClient() {
        override fun onShowCustomView(view: View, callback: CustomViewCallback) {
            leaveFullScreen()
            whole = view
            leaveWhole = callback
            setFullScreen(true)
        }

        override fun onHideCustomView() {
            whole = null
            leaveWhole = null
            setFullScreen(false)
        }

        /** A window that is never shown, only to learn what it leads to. */
        override fun onCreateWindow(view: WebView, dialog: Boolean, byUser: Boolean, result: Message): Boolean {
            // Not for ads that open by themselves.
            if (!byUser) return false
            blank?.destroy()
            val window = WebView(context)
            blank = window
            window.webViewClient = object : WebViewClient() {
                override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                    if (request.url.scheme == "about") return false
                    open(request.url)
                    // Not while it is asking.
                    web.post {
                        if (blank === window) blank = null
                        window.destroy()
                    }
                    return true
                }

                override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                    if (blank === window) blank = null
                    window.destroy()
                    return true
                }
            }
            (result.obj as WebView.WebViewTransport).webView = window
            result.sendToTarget()
            return true
        }

        // Without it, a picture of a play button is shown until the video starts.
        override fun getDefaultVideoPoster() = android.graphics.Bitmap.createBitmap(1, 1, android.graphics.Bitmap.Config.ARGB_8888)
    }

    private companion object {
        const val EVENTS = """
            for (const event of ["playing", "pause", "ended", "emptied"])
                document.addEventListener(event, () => purrly.postMessage(event), true)
            document.addEventListener("touchend", () => purrly.postMessage("tap"), true)
            {
                // Where the stream ends, the page may just let the picture stand still.
                let shown, still = 0
                setInterval(() => {
                    const video = document.querySelector("video"), ad = document.querySelector('[data-a-target^="video-ad"]')
                    const stands = video?.currentTime > 0 && video.currentTime === shown && (!video.paused || video.ended) && !ad
                    shown = video?.currentTime
                    still = stands ? still + 1 : 0
                    if (still % 5 === 3) purrly.postMessage("stands")
                }, 1000)
            }
        """
    }
}
