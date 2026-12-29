package com.purrly.app

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import uniffi.purrly_ffi.ClipException

enum class StreamProblem { OFFLINE, FAILED }

/** The window of the app, as far as the stream is concerned. */
object StreamWindow {
    /** Whether it is a small one over other apps, which only has the stream. */
    var isSmall by mutableStateOf(false)

    /** Whether the stream plays, which is then put into a small window when the app is left. */
    var plays by mutableStateOf(false)

    /** Pauses the stream, such as when the small window was closed. */
    var pause: () -> Unit = {}

    /** Makes the window small. `null` if this phone cannot do that. */
    var shrink: (() -> Unit)? = null
}

/** What the user chose in our own player, for the one that may replace it. */
class Playback {
    var isMuted by mutableStateOf(false)
    var isPaused = false
}

/**
 * The stream of a channel. It takes a lot of memory, all of which is freed once
 * this is no longer shown.
 */
@Composable
fun Player(channel: String, fullScreen: Boolean, setFullScreen: (Boolean) -> Unit) {
    val kind = Screen.player
    // Whenever one of these changes, the player is replaced.
    val version = listOf(kind, AccountModel.login, kind == PlayerKind.TWITCH && Screen.stylesPlayer)
    val playback = remember { Playback() }
    LaunchedEffect(kind) { playback.isPaused = false }
    var problem by remember(channel, version) { mutableStateOf<StreamProblem?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    // Kept here, as the player may be replaced while a clip is made.
    var makesClip by remember { mutableStateOf(false) }
    var clip by remember { mutableStateOf<String?>(null) }
    var clipError by remember { mutableStateOf<ClipException?>(null) }
    val scope = rememberCoroutineScope()

    fun makeClip() {
        if (makesClip) return
        makesClip = true
        scope.launch {
            try {
                clip = client.makeClip(channel)
            } catch (error: ClipException) {
                clipError = error
            }
            makesClip = false
        }
    }

    // The message covers the button to leave it.
    LaunchedEffect(problem) { if (problem != null) setFullScreen(false) }
    val view = LocalView.current
    val plays = StreamWindow.plays
    DisposableEffect(view, plays) {
        view.keepScreenOn = plays
        onDispose { view.keepScreenOn = false }
    }
    Box(Modifier.fillMaxSize().background(Color.Black)) {
        when (kind) {
            PlayerKind.TWITCH -> key(attempt, version) {
                WebPlayer(channel, Screen.stylesPlayer, fullScreen, setFullScreen, { problem = it }, { attempt++ })
            }
            PlayerKind.NATIVE -> key(attempt, version) {
                NativePlayer(channel, playback, fullScreen, setFullScreen, { problem = it }, makesClip, ::makeClip)
            }
        }
        problem?.let { shown ->
            Column(
                Modifier.fillMaxSize().background(Color.Black),
                verticalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterVertically),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text(
                    if (shown == StreamProblem.OFFLINE) "The channel is offline" else "The stream could not be loaded",
                    color = Color.White,
                )
                Text(
                    "Retry",
                    Modifier.clip(CircleShape).border(1.dp, Color.White, CircleShape).clickable {
                        problem = null
                        playback.isPaused = false
                        attempt++
                    }.padding(horizontal = 18.dp, vertical = 8.dp),
                    color = Color.White,
                    fontSize = 14.sp,
                )
            }
        }
    }
    if (StreamWindow.isSmall) return
    clip?.let { address -> ClipMade(address) { clip = null } }
    clipError?.let { error ->
        val title = "The clip could not be made"
        val text = when (error) {
            is ClipException.SignedOut -> "Sign in to make clips."
            is ClipException.NotAllowed -> "Sign in again to allow the app to make clips."
            is ClipException.Refused -> "The channel is offline, or does not let you make clips."
            is ClipException.Failed -> "Try again in a moment."
        }
        val close = { clipError = null }
        if (error is ClipException.SignedOut || error is ClipException.NotAllowed) {
            Question(title, confirm = "Sign in", cancel = "Not now", text = text, dismiss = close) {
                setFullScreen(false)
                SignInModel.start()
            }
        } else {
            Notice(title, text, close)
        }
    }
}

@Composable
private fun ClipMade(address: String, close: () -> Unit) {
    val context = LocalContext.current
    AlertDialog(
        onDismissRequest = close,
        title = { Text("The clip was made", fontSize = 18.sp) },
        confirmButton = {
            Row {
                TextButton(onClick = {
                    copy(context, address)
                    close()
                }) { Text("Copy the link") }
                TextButton(onClick = {
                    TwitchPage.show(context, address)
                    close()
                }) { Text("Show") }
            }
        },
        dismissButton = { TextButton(onClick = close) { Text("Done") } },
    )
}
