package com.purrly.app

import android.content.pm.ActivityInfo
import android.graphics.Rect
import android.provider.Settings
import android.view.OrientationEventListener
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.exclude
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.coerceAtLeast
import androidx.compose.ui.unit.coerceAtMost
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.drop

@Composable
fun Themed(content: @Composable () -> Unit) {
    val scheme = if (colors.isDark) darkColorScheme() else lightColorScheme()
    MaterialTheme(
        colorScheme = scheme.copy(
            primary = colors.link,
            onPrimary = colors.popup,
            background = colors.background,
            onBackground = colors.text,
            surface = colors.background,
            onSurface = colors.text,
            onSurfaceVariant = colors.muted,
            surfaceContainer = colors.popup,
            surfaceContainerHigh = colors.popup,
            surfaceContainerHighest = colors.field,
            surfaceContainerLow = colors.popup,
            secondaryContainer = colors.secondary,
            onSecondaryContainer = colors.text,
            outline = colors.border,
            outlineVariant = colors.border,
            error = colors.red,
        ),
        content = content,
    )
}

/** What lies over the channels, which stay as they are. */
private enum class Cover { NONE, OPEN_CHANNEL, SETTINGS }

@Composable
fun App() = Themed {
    var cover by rememberSaveable { mutableStateOf(Cover.NONE) }
    var showsMentions by rememberSaveable { mutableStateOf(false) }
    // Whether only the stream is shown.
    var fullScreen by rememberSaveable { mutableStateOf(false) }
    // The channel to play, if it is still open.
    val stream = Watching.channel.takeIf { name -> Tabs.chats.any { it.id == name } }
    val small = StreamWindow.isSmall && stream != null
    val sideways = with(LocalDensity.current) { LocalWindowInfo.current.containerSize.height.toDp() } < 480.dp
    // The chat is read without touching it. A stream that plays keeps the screen
    // on in any case.
    val view = LocalView.current
    val awake = Tabs.current != null && PreferencesModel.values.keepsScreenOn || stream != null && StreamWindow.plays
    DisposableEffect(view, awake) {
        view.keepScreenOn = awake
        onDispose { view.keepScreenOn = false }
    }
    if (stream == null && fullScreen) fullScreen = false

    val image = ImageViewer.shown
    // Over the stream, or an image.
    val blackTop = image != null || cover == Cover.NONE && stream != null && !sideways
    SystemBars(fullScreen, whiteTop = colors.isDark || blackTop, whiteBottom = colors.isDark || image != null)
    BackHandler(enabled = fullScreen) { fullScreen = false }
    if (fullScreen) WhenTurnedUpright { fullScreen = false }

    Surface(Modifier.fillMaxSize(), color = colors.background) {
        val screens = remember {
            Screens({ cover = Cover.OPEN_CHANNEL }, { showsMentions = true }, { cover = Cover.SETTINGS })
        }
        Channels(stream, sideways, small, fullScreen, { fullScreen = it }, screens)
        if (small) return@Surface
        if (cover != Cover.NONE) {
            Surface(Modifier.fillMaxSize(), color = colors.popup) {
                Box(Modifier.safeDrawingPadding()) {
                    val close = { cover = Cover.NONE }
                    if (cover == Cover.SETTINGS) SettingsScreen(close) else OpenChannelScreen(close)
                }
            }
        }
        if (image != null) ImageViewerScreen(image)
    }
    if (small) return@Themed
    if (showsMentions) {
        MentionsSheet(dismiss = { showsMentions = false }, pick = { mention ->
            showsMentions = false
            Tabs.select(mention.chat.id)
            if (mention.row.isThere) mention.chat.draft.reply(mention.row)
        })
    }
    if (SignInModel.failed) {
        Question("The sign-in was not completed", confirm = "Try again", dismiss = { SignInModel.failed = false }) {
            SignInModel.start()
        }
    }
    if (CodeSignInModel.running) {
        val code = CodeSignInModel.code
        AlertDialog(
            onDismissRequest = {},
            title = { Text("Sign in with a code", fontSize = 18.sp) },
            text = {
                if (code == null) {
                    Text("Waiting for the code…")
                } else {
                    Column {
                        Text("Enter this code at twitch.tv/activate, on your computer or another phone:")
                        Text(code, Modifier.padding(top = 12.dp), fontSize = 28.sp, fontFamily = FontFamily.Monospace)
                    }
                }
            },
            confirmButton = { TextButton(onClick = CodeSignInModel::cancel) { Text("Cancel") } },
        )
    }
    if (CodeSignInModel.failed) {
        Question("The sign-in was not completed", confirm = "Try again", dismiss = { CodeSignInModel.failed = false }) {
            CodeSignInModel.start()
        }
    }
    if (AccountModel.expired) {
        Question(
            "Please sign in again", confirm = "Sign in", cancel = "Not now",
            text = "Twitch no longer accepts your sign-in.", dismiss = { AccountModel.expired = false },
        ) { SignInModel.start() }
    }
}

/** The bars of the system, which are hidden in full screen. The screen is then turned sideways. */
@Composable
private fun SystemBars(fullScreen: Boolean, whiteTop: Boolean, whiteBottom: Boolean) {
    val activity = LocalActivity.current ?: return
    val bars = remember(activity) { WindowCompat.getInsetsController(activity.window, activity.window.decorView) }
    LaunchedEffect(whiteTop, whiteBottom) {
        bars.isAppearanceLightStatusBars = !whiteTop
        bars.isAppearanceLightNavigationBars = !whiteBottom
    }
    LaunchedEffect(fullScreen) {
        if (fullScreen) {
            bars.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            bars.hide(WindowInsetsCompat.Type.systemBars())
            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        } else {
            bars.show(WindowInsetsCompat.Type.systemBars())
            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
    }
}

/**
 * Leaves full screen when the phone is held upright again, which the system does
 * not tell while the screen is kept sideways.
 */
@Composable
private fun WhenTurnedUpright(leave: () -> Unit) {
    val context = LocalContext.current
    val left by rememberUpdatedState(leave)
    DisposableEffect(context) {
        val listener = object : OrientationEventListener(context) {
            // It may have been upright all the time.
            private var wasSideways = false

            override fun onOrientationChanged(degrees: Int) {
                if (degrees == ORIENTATION_UNKNOWN) return
                if (degrees in 60..120 || degrees in 240..300) wasSideways = true
                val upright = degrees <= 20 || degrees >= 340
                // The user may want the screen to stay as it is.
                val turns = Settings.System.getInt(context.contentResolver, Settings.System.ACCELEROMETER_ROTATION, 0) == 1
                if (wasSideways && upright && turns) left()
            }
        }
        listener.enable()
        onDispose { listener.disable() }
    }
}

/** A part of the screen. */
private data class Place(val x: Dp, val y: Dp, val width: Dp, val height: Dp)

private fun Modifier.at(place: Place) = offset(place.x, place.y).size(place.width, place.height)

/**
 * The stream with the chat below it, or to the right of it on a phone held
 * sideways. They are placed here instead of in a row or a column, so that the
 * stream goes on when the phone is turned.
 */
@Composable
private fun Channels(
    stream: String?, sideways: Boolean, small: Boolean, fullScreen: Boolean, setFullScreen: (Boolean) -> Unit,
    screens: Screens,
) {
    val owner = LocalLifecycleOwner.current
    val names = Tabs.chats.map { it.id }.toSet()
    val sorts = PreferencesModel.values.liveFirst
    LaunchedEffect(AccountModel.signedIn, names, sorts) {
        if (!AccountModel.signedIn) return@LaunchedEffect Tabs.forgetLive()
        owner.repeatOnLifecycle(Lifecycle.State.STARTED) { Tabs.followLive(sorts) }
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val insets = WindowInsets.safeDrawing.exclude(WindowInsets.ime).asPaddingValues()
        val direction = LocalLayoutDirection.current
        val left = insets.calculateStartPadding(direction)
        val right = insets.calculateEndPadding(direction)
        val top = insets.calculateTopPadding()
        val wide = maxWidth - left - right
        val whole = Place(0.dp, 0.dp, maxWidth, maxHeight)
        // The buttons over the stream need some room, and so do those of the chat.
        val mostChat = max(300.dp, wide - 320.dp)
        val chatWidth = Screen.chatWidth.dp.coerceAtLeast(220.dp).coerceAtMost(mostChat)
        // That needs all of the width.
        val fullHeight = (wide * 9 / 16).coerceAtMost((maxHeight - top) * 0.7f)
        val streamHeight = (fullHeight * Screen.streamShare).coerceAtLeast(160.dp).coerceAtMost(fullHeight)
        val only = fullScreen || small

        val player = when {
            only -> whole
            sideways -> Place(left, top, wide - chatWidth, maxHeight - top - insets.calculateBottomPadding())
            else -> Place(left, top, wide, streamHeight)
        }
        // The chat reaches to the bottom: the message field makes room for the bar there.
        val chat = when {
            stream == null -> Place(left, top, wide, maxHeight - top)
            sideways -> Place(maxWidth - right - chatWidth, top, chatWidth, maxHeight - top)
            else -> Place(left, top + streamHeight, wide, maxHeight - top - streamHeight)
        }
        if (stream != null) {
            // Also behind the clock and the camera.
            val black = if (only) whole else if (sideways) whole.copy(width = chat.x) else whole.copy(height = chat.y)
            Box(Modifier.at(black).background(Color.Black))
            val activity = LocalActivity.current as? MainActivity
            var place by remember { mutableStateOf(Rect()) }
            LaunchedEffect(StreamWindow.plays, place) { activity?.shrinkWhenLeft(StreamWindow.plays, place) }
            Box(
                Modifier.at(player).onGloballyPositioned {
                    val bounds = it.boundsInWindow()
                    // Not while it is small, where it is to come back to.
                    if (!StreamWindow.isSmall) {
                        place = Rect(bounds.left.toInt(), bounds.top.toInt(), bounds.right.toInt(), bounds.bottom.toInt())
                    }
                },
            ) { Player(stream, fullScreen, setFullScreen) }
        } else {
            val activity = LocalActivity.current as? MainActivity
            LaunchedEffect(Unit) { activity?.shrinkWhenLeft(false, Rect()) }
        }
        if (only) return@BoxWithConstraints
        Channel(Modifier.at(chat), sideways, screens)
        if (stream != null) {
            Divider(
                sideways,
                if (sideways) Place(chat.x - 11.dp, chat.y + (chat.height - 100.dp) / 2, 22.dp, 100.dp)
                else Place((maxWidth - 64.dp) / 2, chat.y - 11.dp, 64.dp, 22.dp),
                drag = { way ->
                    if (sideways) {
                        Screen.chatWidth = (chatWidth - way.x).coerceAtLeast(220.dp).coerceAtMost(mostChat).value
                    } else {
                        Screen.streamShare = ((streamHeight + way.y).coerceAtLeast(160.dp) / fullHeight).coerceAtMost(1f)
                    }
                },
                reset = { if (sideways) Screen.chatWidth = 300f else Screen.streamShare = 1f },
            )
        }
    }
}

private class Way(val x: Dp, val y: Dp)

/** Lies on the line between the stream and the chat, to be dragged. */
@Composable
private fun Divider(sideways: Boolean, place: Place, drag: (Way) -> Unit, reset: () -> Unit) {
    val dragged by rememberUpdatedState(drag)
    val wasReset by rememberUpdatedState(reset)
    // It moves along, so its own coordinates are of no use.
    var room by remember { mutableStateOf<LayoutCoordinates?>(null) }
    val density = LocalDensity.current
    Box(
        Modifier.at(place).onGloballyPositioned { room = it }
            .semantics { contentDescription = if (sideways) "Width of the chat" else "Height of the stream" }
            .pointerInput(Unit) { detectTapGestures(onDoubleTap = { wasReset() }) }
            .pointerInput(density) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    fun onScreen(at: Offset) = room?.takeIf { it.isAttached }?.localToRoot(at)
                    var last = onScreen(down.position) ?: return@awaitEachGesture
                    while (true) {
                        val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                        if (!change.pressed) break
                        val now = onScreen(change.position) ?: break
                        val way = now - last
                        if (way.getDistance() < 1) continue
                        last = now
                        change.consume()
                        dragged(with(density) { Way(way.x.toDp(), way.y.toDp()) })
                    }
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        Box(Modifier.size(if (sideways) 4.dp else 36.dp, if (sideways) 36.dp else 4.dp).clip(CircleShape).background(Color.Gray))
    }
}

/** The tabs, and the chat of the selected one. */
@Composable
private fun Channel(modifier: Modifier, sideways: Boolean, screens: Screens) {
    val chat = Tabs.current
    // The last swipe to another channel.
    var swiped by remember { mutableStateOf<Swipe?>(null) }
    Column(modifier) {
        if (!Screen.hidesTabs || chat == null) {
            TabBar()
            HorizontalDivider(color = colors.separator)
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
            if (chat == null) {
                Empty("No channels", Modifier.align(Alignment.Center), R.drawable.thread) {
                    Button(onClick = screens.openChannel) { Text("Open a channel") }
                }
            } else {
                Pages(chat) { swiped = Swipe(it) }
                if (Screen.hidesTabs) SwipedName(swiped, Modifier.align(Alignment.TopCenter))
                StatusRows(chat, Modifier.align(Alignment.BottomCenter))
            }
        }
        Composer(chat, sideways, screens) { chat?.list?.scrollToEnd() }
    }
    if (chat == null) return
    MessageMenu(chat)
    // Not over an image, which would be behind it.
    if (ImageViewer.shown == null) chat.thread?.let { ThreadSheet(chat, it) { chat.thread = null } }
    chat.moderated?.let { ModerationSheet(chat, it) { chat.moderated = null } }
}

/** Each one is new, to start the time anew. */
private class Swipe(val name: String)

/** The channel that a swipe led to, over the top of the chat for a moment. */
@Composable
private fun SwipedName(swiped: Swipe?, modifier: Modifier) {
    // Not again when it comes back into view.
    var over by remember { mutableStateOf(swiped) }
    LaunchedEffect(swiped) {
        delay(3_000)
        over = swiped
    }
    AnimatedVisibility(
        // Not once another one was chosen some other way.
        swiped !== over && swiped?.name == Tabs.marked,
        // Below the handle to resize the stream.
        modifier.padding(top = 6.dp),
        enter = fadeIn(),
        exit = fadeOut(),
    ) {
        Text(
            swiped?.name.orEmpty(),
            // Room for the shadow, which is cut off while it fades.
            Modifier.padding(8.dp).shadow(6.dp, CircleShape).clip(CircleShape).background(colors.field)
                .border(1.dp, colors.border, CircleShape)
                .padding(horizontal = 16.dp, vertical = 6.dp),
            fontSize = 14.sp,
            fontWeight = FontWeight.SemiBold,
        )
    }
}

/** The chats side by side, to swipe between them. */
@OptIn(androidx.compose.foundation.layout.ExperimentalLayoutApi::class)
@Composable
private fun Pages(shown: Chat, swiped: (String) -> Unit) {
    val order = Tabs.chats.map { it.id }
    val pager = rememberPagerState(order.indexOf(Tabs.selected).coerceAtLeast(0)) { Tabs.chats.size }
    LaunchedEffect(Tabs.selected, order) {
        val wanted = order.indexOf(Tabs.selected)
        if (wanted >= 0 && wanted != pager.currentPage) pager.scrollToPage(wanted)
    }
    LaunchedEffect(pager) {
        // Where a swipe led to.
        snapshotFlow { pager.settledPage }.drop(1).collect { page ->
            val chat = Tabs.chats.getOrNull(page) ?: return@collect
            if (chat.id == Tabs.selected) return@collect
            Tabs.select(chat.id)
            swiped(chat.id)
        }
    }
    LaunchedEffect(pager) {
        snapshotFlow { if (pager.isScrollInProgress) Tabs.chats.getOrNull(pager.targetPage)?.id else null }
            .collect { Tabs.coming = it }
    }
    // Whether the list is high enough for the cards while the user types.
    var hasRoom by remember { mutableStateOf(true) }
    val density = LocalDensity.current
    val palette = colors
    val preferences = PreferencesModel.values
    // Follows the text size of the phone, too.
    val scale = density.fontScale
    HorizontalPager(
        pager, Modifier.fillMaxSize().onSizeChanged { hasRoom = it.height >= with(density) { 240.dp.toPx() } },
        key = { Tabs.chats.getOrNull(it)?.id ?: it }, beyondViewportPageCount = 1,
    ) { page ->
        val chat = Tabs.chats.getOrNull(page) ?: return@HorizontalPager
        Box(Modifier.fillMaxSize()) {
            AndroidView(
                // Views would draw beyond their bounds.
                modifier = Modifier.fillMaxSize().clipToBounds(),
                factory = { ChatList(it, chat) },
                update = { it.show(palette, preferences, scale) },
            )
            // With the keyboard and the stream, or on a phone held sideways, they
            // would cover all messages.
            if (hasRoom || chat !== shown || !WindowInsets.isImeVisible) TopCards(chat)
        }
    }
}
