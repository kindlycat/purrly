package com.purrly.app

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLocale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import android.view.accessibility.AccessibilityManager
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import uniffi.purrly_ffi.StreamInfo

/**
 * The buttons over the video of `NativePlayer`. They fade while it plays, and a
 * tap brings them back.
 */
@Composable
fun PlayerControls(
    stream: StreamPlayer, channel: String, info: StreamInfo?, fullScreen: Boolean, setFullScreen: (Boolean) -> Unit,
    makesClip: Boolean, makeClip: () -> Unit,
) {
    val context = LocalContext.current
    var shown by remember { mutableStateOf(true) }
    // Counts what is done with the buttons, which keeps them for longer.
    var uses by remember { mutableIntStateOf(0) }
    val title = info?.title.orEmpty()
    var wholeTitle by remember(title) { mutableStateOf(false) }
    var copied by remember(title, wholeTitle) { mutableStateOf(false) }
    var choosesQuality by remember { mutableStateOf(false) }
    // They have to be there to be found by touching.
    val spoken = remember { context.getSystemService(AccessibilityManager::class.java) }.isTouchExplorationEnabled
    LaunchedEffect(shown, uses, stream.state, spoken, wholeTitle, choosesQuality) {
        if (spoken) shown = true
        if (!shown || spoken || wholeTitle || choosesQuality || stream.state != StreamPlayer.State.PLAYING) return@LaunchedEffect
        delay(3000)
        shown = false
    }
    // How many seconds the stream is behind, while that is shown.
    var behind by remember { mutableStateOf<Double?>(null) }
    LaunchedEffect(stream, shown, stream.state, Screen.showsDelay) {
        if (!Screen.showsDelay) behind = null
        while (shown && Screen.showsDelay) {
            behind = stream.secondsBehind()
            delay(1000)
        }
    }
    val opacity by animateFloatAsState(if (shown) 1f else 0f, label = "controls")

    @Composable
    fun Control(icon: Int, label: String, size: Dp = 22.dp, run: () -> Unit) {
        Box(
            Modifier.size(if (size > 30.dp) 72.dp else 44.dp).clip(CircleShape).clickable {
                uses++
                run()
            },
            contentAlignment = Alignment.Center,
        ) { Icon(painterResource(icon), label, Modifier.size(size), tint = Color.White) }
    }

    BoxWithConstraints(
        Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.4f * opacity)).pointerInput(Unit) {
            detectTapGestures {
                wholeTitle = false
                shown = !shown
            }
        },
    ) {
        // Without them, taps reach what is behind.
        if (opacity > 0) {
            Box(Modifier.fillMaxSize().alpha(opacity).then(if (fullScreen) Modifier.safeDrawingPadding() else Modifier)) {
                // A long title needs its room.
                if (stream.state != StreamPlayer.State.LOADING && !wholeTitle) {
                    Box(Modifier.align(Alignment.Center)) {
                        if (stream.state == StreamPlayer.State.PLAYING) {
                            Control(R.drawable.pause, "Pause", 44.dp, stream::togglePlaying)
                        } else {
                            Control(R.drawable.play, "Play", 44.dp, stream::togglePlaying)
                        }
                    }
                }
                Row(Modifier.align(Alignment.TopStart).fillMaxWidth().padding(end = 4.dp)) {
                    // A tap shows all of the title, with a button to copy it.
                    Column(
                        Modifier.weight(1f).clickable(enabled = title.isNotEmpty()) {
                            uses++
                            wholeTitle = !wholeTitle
                        }.padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(2.dp),
                    ) {
                        Text(
                            info?.name ?: channel, color = Color.White, fontSize = 14.sp, lineHeight = 18.sp,
                            fontWeight = FontWeight.SemiBold, maxLines = 1,
                        )
                        if (title.isNotEmpty()) {
                            Text(
                                title, color = Color.White.copy(alpha = 0.85f), fontSize = 13.sp, lineHeight = 17.sp,
                                maxLines = if (wholeTitle) Int.MAX_VALUE else 1, overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    if (wholeTitle) {
                        Control(if (copied) R.drawable.check else R.drawable.copy, if (copied) "Copied" else "Copy the title") {
                            copy(context, title)
                            copied = true
                        }
                    } else {
                        if (makesClip) {
                            Box(Modifier.size(44.dp), contentAlignment = Alignment.Center) {
                                CircularProgressIndicator(Modifier.size(22.dp), color = Color.White, strokeWidth = 2.dp)
                            }
                        } else {
                            Control(R.drawable.cut, "Make a clip", run = makeClip)
                        }
                        Control(R.drawable.follow, "Follow") { TwitchPage.show(context, TwitchPage.channel(channel)) }
                        Control(R.drawable.gift, "Subscribe or give a sub") {
                            TwitchPage.show(context, TwitchPage.subscribe(channel))
                        }
                    }
                }
                Row(
                    Modifier.align(Alignment.BottomStart).fillMaxWidth().padding(horizontal = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    // These give way to the buttons.
                    Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                        // Jumps to the newest video. The dot is red while that would not gain much.
                        Row(
                            Modifier.height(44.dp).clip(CircleShape).clickable {
                                uses++
                                stream.goLive()
                            }.semantics { contentDescription = if (stream.isLive) "Live" else "Go to live" }
                                .padding(horizontal = 8.dp),
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Box(Modifier.size(8.dp).clip(CircleShape).background(if (stream.isLive) Color.Red else Color.Gray))
                            Label("Live")
                        }
                        if (info != null) {
                            val viewers = info.viewers.toLong()
                            Row(
                                Modifier.padding(horizontal = 8.dp).semantics { contentDescription = "$viewers viewers" },
                                horizontalArrangement = Arrangement.spacedBy(4.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Icon(painterResource(R.drawable.person), null, Modifier.size(14.dp), tint = Color.White)
                                Label(remember(viewers) { compact(viewers) })
                            }
                        }
                    }
                    // How many seconds the stream is behind what happens.
                    behind?.let {
                        // Small phones have no room for more.
                        val digits = if (it < 10 && this@BoxWithConstraints.maxWidth >= 380.dp) 1 else 0
                        Row(
                            Modifier.padding(horizontal = 4.dp).clearAndSetSemantics {
                                contentDescription = "Delay: ${it.roundToInt()} seconds"
                            },
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(painterResource(R.drawable.gauge), null, Modifier.size(16.dp), tint = Color.White)
                            Label(String.format(LocalLocale.current.platformLocale, "%.${digits}fs", it))
                        }
                    }
                    Control(if (stream.isMuted) R.drawable.muted else R.drawable.sound, if (stream.isMuted) "Unmute" else "Mute") {
                        stream.toggleSound()
                    }
                    Box {
                        Box(
                            Modifier.height(44.dp).widthIn(min = 52.dp).clip(CircleShape)
                                .clickable(enabled = stream.qualities.isNotEmpty()) { choosesQuality = true }
                                .semantics { contentDescription = "Quality: ${stream.qualityName}" },
                            contentAlignment = Alignment.Center,
                        ) { Label(stream.qualityName) }
                        DropdownMenu(choosesQuality, { choosesQuality = false }, containerColor = colors.popup) {
                            val chosen = if (stream.isAuto) AUTO_QUALITY else stream.shownQuality
                            for (quality in listOf(AUTO_QUALITY) + stream.qualities) {
                                DropdownMenuItem(
                                    text = {
                                        Text(
                                            if (quality != AUTO_QUALITY) "${quality}p"
                                            else if (stream.isAuto) "Auto (${stream.shownQuality}p)" else "Auto",
                                        )
                                    },
                                    trailingIcon = {
                                        if (quality == chosen) Icon(painterResource(R.drawable.check), "Chosen")
                                    },
                                    onClick = {
                                        choosesQuality = false
                                        Screen.quality = quality
                                    },
                                )
                            }
                        }
                    }
                    StreamWindow.shrink?.let { Control(R.drawable.small_window, "Picture in picture", run = it) }
                    if (fullScreen) {
                        Control(R.drawable.leave_full_screen, "Leave full screen") { setFullScreen(false) }
                    } else {
                        Control(R.drawable.full_screen, "Full screen") { setFullScreen(true) }
                    }
                }
            }
        }
        if (stream.state == StreamPlayer.State.LOADING) {
            CircularProgressIndicator(Modifier.align(Alignment.Center), color = Color.White)
        }
    }
}

@Composable
private fun Label(text: String) =
    Text(text, color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
