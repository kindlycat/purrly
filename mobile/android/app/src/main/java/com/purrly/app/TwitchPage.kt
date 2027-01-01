package com.purrly.app

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.os.Message
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebStorage
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowCompat

/**
 * Pages of Twitch's website, to sign in and for what the app cannot do itself.
 * The user stays logged in there, also in the players.
 */
object TwitchPage {
    /** The channel, with a button to follow it. */
    fun channel(login: String) = "https://m.twitch.tv/$login/home"

    /** To subscribe, or to give a sub to others. */
    fun subscribe(login: String) = "https://www.twitch.tv/subs/$login"

    /**
     * The chat, with the prediction or poll to take part in. Phones are led away
     * from the page of the channel that has it.
     */
    fun chat(login: String) = "https://www.twitch.tv/popout/$login/chat"

    /** To report a user. */
    fun report(login: String) = "https://www.twitch.tv/$login/report"

    fun show(context: Context, address: String, signsIn: Boolean = false) {
        val intent = Intent(context, TwitchPageActivity::class.java)
            .putExtra(TwitchPageActivity.ADDRESS, address)
            .putExtra(TwitchPageActivity.SIGNS_IN, signsIn)
            // The stream does not go into a small window for it.
            .addFlags(Intent.FLAG_ACTIVITY_NO_USER_ACTION)
        context.startActivity(intent)
    }

    /**
     * What the website knows the user by, for the players. Only for requests to
     * Twitch.
     */
    fun token(): String? = runCatching { CookieManager.getInstance().getCookie("https://www.twitch.tv") }
        .getOrNull()
        ?.split("; ")
        ?.firstOrNull { it.startsWith("auth-token=") }
        ?.substringAfter('=')

    /** Counts the times the user signed out, after which the player has to load again. */
    var signOuts by mutableIntStateOf(0)
        private set

    fun signOut() {
        // Told when they are gone.
        CookieManager.getInstance().removeAllCookies { signOuts++ }
        CookieManager.getInstance().flush()
        WebStorage.getInstance().deleteAllData()
    }
}

/** A page of Twitch in a web view, over the app. */
class TwitchPageActivity : ComponentActivity() {
    /** The page, and over it the windows that it opened. */
    private val pages = mutableStateListOf<WebView>()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Not the one of the activity, which sets the bars again when the phone is turned.
        WindowCompat.enableEdgeToEdge(window)
        window.isNavigationBarContrastEnforced = false
        WindowCompat.getInsetsController(window, window.decorView).apply {
            isAppearanceLightStatusBars = !colors.isDark
            isAppearanceLightNavigationBars = !colors.isDark
        }
        val address = intent.getStringExtra(ADDRESS) ?: return finish()
        if (intent.getBooleanExtra(SIGNS_IN, false) && !SignInModel.waitsFor(address)) {
            // Nobody would hear of its answer, such as when the system ended the app
            // meanwhile and opens the page again.
            if (savedInstanceState != null) SignInModel.failed = true
            return finish()
        }
        pages.add(page().apply { loadUrl(address) })
        setContent {
            Themed {
                BackHandler {
                    val top = pages.lastOrNull()
                    if (top?.canGoBack() == true) top.goBack() else top?.let(::close)
                }
                Surface(Modifier.fillMaxSize(), color = colors.popup) {
                    Column(Modifier.safeDrawingPadding()) {
                        Box(Modifier.fillMaxWidth()) {
                            Text("Twitch", Modifier.align(Alignment.Center), fontWeight = FontWeight.SemiBold)
                            TextButton(onClick = ::finish, Modifier.align(Alignment.CenterEnd)) { Text("Done") }
                        }
                        pages.lastOrNull()?.let { top ->
                            key(top) { AndroidView(modifier = Modifier.fillMaxSize(), factory = { top }) }
                        }
                    }
                }
            }
        }
    }

    override fun onStop() {
        super.onStop()
        // The login is kept, also if the app is ended soon.
        CookieManager.getInstance().flush()
    }

    override fun onDestroy() {
        super.onDestroy()
        pages.forEach(::destroy)
        pages.clear()
        val address = intent.getStringExtra(ADDRESS)
        if (isFinishing && address != null && intent.getBooleanExtra(SIGNS_IN, false)) SignInModel.pageClosed(address)
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun page(): WebView = WebView(this).apply {
        layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)
        settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            // Such as to pay.
            setSupportMultipleWindows(true)
            javaScriptCanOpenWindowsAutomatically = true
            allowFileAccess = false
            allowContentAccess = false
        }
        webViewClient = object : WebViewClient() {
            // Not to other apps, such as Twitch's.
            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) =
                request.url.scheme !in listOf("https", "http", "about")

            override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                finish()
                return true
            }
        }
        webChromeClient = object : WebChromeClient() {
            override fun onCreateWindow(view: WebView, dialog: Boolean, byUser: Boolean, result: Message): Boolean {
                val window = page()
                pages.add(window)
                (result.obj as WebView.WebViewTransport).webView = window
                result.sendToTarget()
                return true
            }

            override fun onCloseWindow(window: WebView) = close(window)
        }
    }

    private fun close(page: WebView) {
        if (page === pages.firstOrNull()) {
            finish()
        } else if (pages.remove(page)) {
            // Not while it is asking.
            page.post { destroy(page) }
        }
    }

    private fun destroy(page: WebView) {
        (page.parent as? ViewGroup)?.removeView(page)
        page.destroy()
    }

    companion object {
        const val ADDRESS = "address"
        const val SIGNS_IN = "signsIn"
    }
}
