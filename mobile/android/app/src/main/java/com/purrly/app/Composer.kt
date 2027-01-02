package com.purrly.app

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imeAnimationTarget
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.delay
import uniffi.purrly_ffi.AccountState
import uniffi.purrly_ffi.Suggestion
import uniffi.purrly_ffi.charsLeft
import kotlin.math.max
import kotlin.math.min

/** What the menu of the app opens. */
class Screens(val openChannel: () -> Unit, val showMentions: () -> Unit, val showSettings: () -> Unit)

/**
 * Where messages are written, with the menu of the app to its left. Also takes
 * the room of the keyboard, or of the emote panel in its place. `chat` is `null`
 * while there is no channel.
 */
@Composable
fun Composer(chat: Chat?, sideways: Boolean, screens: Screens, sent: () -> Unit) {
    val signedIn = AccountModel.signedIn
    val draft = chat?.draft
    Column(Modifier.fillMaxWidth()) {
        if (signedIn && draft != null) {
            if (draft.suggestions.isNotEmpty()) Suggested(draft)
            draft.replyTo?.let { row ->
                Row(Modifier.padding(start = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Icon(painterResource(R.drawable.reply), null, Modifier.size(16.dp), tint = colors.muted)
                    Text(
                        buildAnnotatedString {
                            withStyle(SpanStyle(fontWeight = FontWeight.Bold)) { append(row.name) }
                            append(" ${row.text}")
                        },
                        Modifier.weight(1f).padding(start = 8.dp),
                        fontSize = 13.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    IconButton(onClick = { draft.reply(null) }) {
                        Icon(painterResource(R.drawable.close), "Do not reply", Modifier.size(18.dp))
                    }
                }
            }
        }
        Row(
            Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.Bottom,
        ) {
            MainMenu(chat?.id, screens)
            if (draft == null) return@Row
            val shape = RoundedCornerShape(20.dp)
            if (signedIn) {
                Field(draft, Modifier.weight(1f).clip(shape).background(colors.field), sent)
            } else {
                Box(
                    Modifier.weight(1f).heightIn(min = 40.dp).clip(shape).background(colors.field)
                        .clickable(onClick = SignInModel::start)
                        .padding(horizontal = 14.dp),
                    contentAlignment = Alignment.CenterStart,
                ) {
                    Text("Sign in to chat", color = colors.muted)
                }
            }
            SendButton(draft, signedIn, sent)
        }
        Below(draft.takeIf { signedIn }, sideways)
    }
}

/**
 * The room below the message field: of the keyboard, of the emote panel, or of
 * the bar of the system. One takes the place of the other without the message
 * field moving.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Below(draft: Draft?, sideways: Boolean) {
    val keyboard = WindowInsets.ime
    val bars = WindowInsets.navigationBars
    val target = WindowInsets.imeAnimationTarget
    val density = LocalDensity.current
    val visible = WindowInsets.isImeVisible
    val searches = draft?.searchesEmotes == true
    val shows = draft?.showsEmotes == true
    LaunchedEffect(draft, visible, searches) {
        if (draft == null || !visible || searches) return@LaunchedEffect
        // The keyboard slides in over the panel, which stays until then.
        delay(500)
        draft.showsEmotes = false
    }
    val height = with(density) { (target.getBottom(this) - bars.getBottom(this)).toDp().value }
    LaunchedEffect(height, visible) {
        // With a connected keyboard there is only a low bar.
        if (visible && !sideways && !searches && height > 200) Screen.keyboardHeight = height
    }
    BackHandler(enabled = shows && !visible) { draft?.showsEmotes = false }

    val inPlace = if (sideways) 160f else if (Screen.keyboardHeight > 0) Screen.keyboardHeight else 300f
    Layout(content = { if (draft != null && shows) EmotePanel(draft) }) { content, room ->
        val bar = bars.getBottom(this)
        val covered = max(keyboard.getBottom(this), bar)
        val panel = content.firstOrNull()
        val whole = if (panel == null) 0 else inPlace.dp.roundToPx()
        // Above the keyboard of its own search field, it has less room.
        val searching = if (panel != null && searches && covered > bar) (if (sideways) 90 else 220).dp.roundToPx() else 0
        val total = max(max(covered, whole + bar), covered + min(searching, whole))
        val shown = if (searching > 0) total - covered else whole
        val placed = panel?.measure(room.copy(minWidth = room.maxWidth, minHeight = shown, maxHeight = shown))
        layout(room.maxWidth, min(total, room.maxHeight)) { placed?.place(0, 0) }
    }
}

@Composable
private fun Field(draft: Draft, modifier: Modifier, sent: () -> Unit) {
    val palette = colors
    val preferences = PreferencesModel.values
    LaunchedEffect(draft, palette, preferences.colorsMentions, preferences.adjustsNames) { draft.colorMentions() }
    Row(modifier.heightIn(min = 40.dp), verticalAlignment = Alignment.Bottom) {
        AndroidView(
            modifier = Modifier.weight(1f),
            factory = { MessageField(it) },
            // The text of another channel in the same field: the keyboard stays.
            update = {
                it.send = { draft.send(sent) }
                it.show(palette)
                it.show(draft)
            },
            onRelease = { it.show(null as Draft?) },
        )
        // Only when it matters.
        val text = draft.text
        val left = remember(text) { charsLeft(text) }
        if (left != null && left < 50) {
            Box(Modifier.height(40.dp), contentAlignment = Alignment.Center) {
                Text(
                    "$left", Modifier.semantics { contentDescription = "$left characters left" },
                    color = if (left < 0) colors.red else colors.muted, fontSize = 12.sp,
                )
            }
        }
        Box(Modifier.size(44.dp, 40.dp).clickable(onClick = draft::toggleEmotes), contentAlignment = Alignment.Center) {
            Icon(
                painterResource(if (draft.showsEmotes) R.drawable.keyboard else R.drawable.emotes),
                if (draft.showsEmotes) "Show the keyboard" else "Show emotes",
                Modifier.size(24.dp),
            )
        }
    }
}

@Composable
private fun SendButton(draft: Draft, signedIn: Boolean, sent: () -> Unit) {
    val enabled = signedIn && draft.text.isNotBlank() && !draft.sending
    Box(
        Modifier.size(40.dp).clip(CircleShape).clickable(enabled, role = Role.Button) { draft.send(sent) },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            painterResource(R.drawable.send_outline), "Send", Modifier.size(24.dp),
            tint = if (enabled) colors.link else colors.muted.copy(alpha = 0.5f),
        )
    }
}

@Composable
private fun Suggested(draft: Draft) {
    LazyRow(
        Modifier.height(44.dp).padding(horizontal = 4.dp), horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        items(draft.suggestions) { suggestion ->
            Box(
                // The room around it can be tapped too.
                Modifier.height(44.dp).widthIn(min = 44.dp).clickable { draft.complete(suggestion) }
                    .semantics { contentDescription = suggestion.label },
                contentAlignment = Alignment.Center,
            ) {
                Suggested(suggestion)
            }
        }
    }
}

/** An emote, or its name if there is no picture of it. */
@Composable
private fun Suggested(suggestion: Suggestion) {
    val url = suggestion.image
    if (url == null) {
        val values = PreferencesModel.values
        val own = suggestion.color?.takeIf { values.colorsMentions }?.let { Color(values.nameColor(it, colors.fieldColor)) }
        Box(
            Modifier.height(36.dp).widthIn(min = 44.dp).clip(CircleShape).background(colors.field)
                .padding(horizontal = 10.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(suggestion.label, color = own ?: colors.text, fontWeight = FontWeight.Bold, fontSize = 14.sp)
        }
        return
    }
    var picture by remember(url) { mutableStateOf<Picture?>(null) }
    var missing by remember(url) { mutableStateOf(false) }
    var frame by remember(url) { mutableIntStateOf(0) }
    DisposableEffect(url) {
        val find = {
            picture = picture ?: Pictures.picture(url)
            missing = picture == null && Pictures.isMissing(url)
        }
        find()
        Pictures.listeners.add(find)
        onDispose { Pictures.listeners.remove(find) }
    }
    val found = picture
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(found, owner) {
        if (found?.isAnimated == true) owner.animate { now -> frame = found.frameAt(now) }
    }
    if (found != null) {
        Image(found.frame(frame).asImageBitmap(), null, Modifier.height(28.dp).widthIn(min = 28.dp))
    } else if (missing) {
        Text(suggestion.label, fontSize = 14.sp)
    }
}

/** The menu opened by the user's avatar. */
@Composable
private fun MainMenu(channel: String?, screens: Screens) {
    var open by remember { mutableStateOf(false) }
    var signsOut by remember { mutableStateOf(false) }
    Box {
        Box(
            Modifier.size(40.dp).clip(CircleShape).clickable(onClickLabel = "Menu") { open = true },
            contentAlignment = Alignment.Center,
        ) {
            val avatar = AccountModel.avatar
            if (SignInModel.running) {
                // It can still be opened, to start over.
                CircularProgressIndicator(Modifier.size(28.dp))
            } else if (avatar != null) {
                Image(avatar.asImageBitmap(), "Menu", Modifier.size(32.dp).clip(CircleShape))
            } else {
                Icon(painterResource(R.drawable.account), "Menu", Modifier.size(32.dp))
            }
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }, containerColor = colors.popup) {
            @Composable
            fun Item(title: String, icon: Int, color: Color = colors.text, run: () -> Unit) = DropdownMenuItem(
                text = { Text(title, color = color) },
                leadingIcon = { Icon(painterResource(icon), null, Modifier.size(20.dp), tint = color) },
                onClick = {
                    open = false
                    run()
                },
            )
            Item("New tab", R.drawable.add, run = screens.openChannel)
            if (channel != null) {
                val hidden = Screen.hidesTabs
                Item(if (hidden) "Show tabs" else "Hide tabs", if (hidden) R.drawable.show else R.drawable.hide) {
                    Screen.hidesTabs = !hidden
                }
                if (Screen.showsPlayer) {
                    // What the button next to the tabs does, which may be hidden.
                    val watched = Watching.channel
                    if (watched.isEmpty()) {
                        Item("Show player", R.drawable.watch) { Watching.show(channel) }
                    } else if (watched != channel) {
                        Item("Switch player to this channel", R.drawable.switch_player) { Watching.show(channel) }
                    }
                    if (watched.isNotEmpty()) Item("Hide player", R.drawable.close) { Watching.hide() }
                }
            }
            if (AccountModel.signedIn) Item("Mentions", R.drawable.mention, run = screens.showMentions)
            Item("Settings", R.drawable.settings, run = screens.showSettings)
            HorizontalDivider(color = colors.separator)
            val account = AccountModel.state
            if (account is AccountState.SignedIn) {
                Item("Sign out (${account.name})", R.drawable.sign_out, colors.red) { signsOut = true }
            } else {
                Item("Sign in to Twitch", R.drawable.account, run = SignInModel::start)
                if (CodeSignInModel.offered) {
                    Item("Sign in with a code", R.drawable.account, run = CodeSignInModel::start)
                }
                // From one of its pages, or left from an earlier sign-in.
                if (remember { TwitchPage.token() != null }) {
                    Item("Sign out of Twitch's website", R.drawable.sign_out, colors.red) { signsOut = true }
                }
            }
        }
    }
    if (signsOut) {
        Question("Sign out?", confirm = "Sign out", dismiss = { signsOut = false }) {
            // Only of the website, if not signed in here.
            if (AccountModel.signedIn) client.signOut()
            TwitchPage.signOut()
        }
    }
}
