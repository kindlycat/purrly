package com.purrly.app

import android.content.Context
import android.text.format.Formatter
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderState
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.graphics.drawable.toBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.purrly_ffi.Blocked
import uniffi.purrly_ffi.ModerationException
import uniffi.purrly_ffi.Names
import java.io.File
import java.text.NumberFormat
import java.time.LocalDate
import java.time.LocalTime
import java.time.ZoneId

private enum class SettingsPage(val title: String, val icon: Int) {
    APPEARANCE("Appearance", R.drawable.palette),
    CHAT("Chat", R.drawable.chat),
    PREVIEWS("Previews", R.drawable.image),
    EMOTES("Emotes", R.drawable.emotes),
    PLAYER("Player", R.drawable.watch),
    BLOCKED_USERS("Blocked users", R.drawable.block_user),
    STORAGE("Storage", R.drawable.storage),
    ABOUT("About", R.drawable.info),
}

@Composable
fun SettingsScreen(close: () -> Unit) {
    // `null` for the list of the pages.
    var page by rememberSaveable { mutableStateOf<SettingsPage?>(null) }
    // Where the list is stays while a page is shown.
    val scroll = rememberScrollState()
    page?.let { shown -> return Page(shown) { page = null } }
    BackHandler(onBack = close)
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Settings", Modifier.weight(1f), fontWeight = FontWeight.SemiBold, fontSize = 20.sp)
            IconButton(onClick = close) { Icon(painterResource(R.drawable.close), "Close") }
        }
        Column(
            Modifier.weight(1f).verticalScroll(scroll).padding(start = 16.dp, end = 16.dp, bottom = 24.dp),
        ) {
            val last = listOf(SettingsPage.STORAGE, SettingsPage.ABOUT)
            val groups = listOf(
                SettingsPage.entries - SettingsPage.BLOCKED_USERS - last,
                listOf(SettingsPage.BLOCKED_USERS).filter { AccountModel.signedIn },
                last,
            )
            for (group in groups.filter { it.isNotEmpty() }) {
                Section {
                    for (entry in group) {
                        Line(entry.title, Modifier.clickable(role = Role.Button) { page = entry }, entry.icon) {}
                    }
                }
            }
        }
    }
}

@Composable
private fun Page(page: SettingsPage, back: () -> Unit) {
    BackHandler(onBack = back)
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(onClick = back) { Icon(painterResource(R.drawable.back), "Back") }
            Text(page.title, fontWeight = FontWeight.SemiBold, fontSize = 20.sp)
        }
        Column(
            Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, bottom = 24.dp),
        ) {
            val values = PreferencesModel.values
            when (page) {
                SettingsPage.APPEARANCE -> Look(values)
                SettingsPage.CHAT -> ChatSettings(values)
                SettingsPage.PREVIEWS -> Previews(values)
                SettingsPage.EMOTES -> Emotes(values)
                SettingsPage.PLAYER -> PlayerSettings()
                SettingsPage.BLOCKED_USERS -> BlockedUsers()
                SettingsPage.STORAGE -> Storage()
                SettingsPage.ABOUT -> About()
            }
        }
    }
}

@Composable
private fun PlayerSettings() {
    val opens = "Opens the player when the channel of the current tab goes live. Needs an account."
    Section(footer = opens.takeIf { Screen.showsPlayer }) {
        ToggleLine("Show player", Screen.showsPlayer) { on ->
            Screen.showsPlayer = on
            if (on) openLive() else Watching.close()
        }
        if (Screen.showsPlayer) {
            ToggleLine("Auto-open stream", Screen.opensStreams) { on ->
                Screen.opensStreams = on
                if (on) openLive()
            }
        }
    }
    if (!Screen.showsPlayer) return
    val native = Screen.player == PlayerKind.NATIVE
    Section {
        Choice("Player", Screen.player, listOf(PlayerKind.TWITCH to "Twitch", PlayerKind.NATIVE to "Native")) {
            Screen.player = it
        }
    }
    if (native) {
        Section("Max auto quality") {
            val limits = listOf(BEST_QUALITY to "Best") + listOf(1080, 720, 480, 360).map { it to "${it}p" }
            Choice("Wi-Fi", Screen.qualityLimit, limits) { Screen.qualityLimit = it }
            Choice("Cellular", Screen.cellularQualityLimit, limits) { Screen.cellularQualityLimit = it }
        }
    }
    Section("Overlay") {
        if (!native) ToggleLine("Restyle Twitch's overlay", Screen.stylesPlayer) { Screen.stylesPlayer = it }
        if (native || Screen.stylesPlayer) ToggleLine("Show delay", Screen.showsDelay) { Screen.showsDelay = it }
    }
}

/** Opens the player for what is live, after a setting of it was turned on. */
private fun openLive() =
    Watching.turnedOn(Tabs.chats.map { it.id }.filter { it in Tabs.live }, Tabs.selected)

@Composable
private fun Look(values: Preferences) {
    Section("Text") {
        Line("Font size: ${values.fontSize}") {
            Step("−", "Smaller", values.fontSize > 10) { copy(fontSize = fontSize - 1) }
            Step("+", "Larger", values.fontSize < 30) { copy(fontSize = fontSize + 1) }
        }
    }
    Section("Theme") {
        val schemes = listOf(Scheme.AUTO to "Auto", Scheme.LIGHT to "Light", Scheme.DARK to "Dark")
        Choice("Color scheme", values.scheme, schemes) { new -> PreferencesModel.change { copy(scheme = new) } }
        Choice("Light theme", values.lightTheme, Palettes.light.map { it.theme to it.name }) { new ->
            PreferencesModel.change { copy(lightTheme = new) }
        }
        Choice("Dark theme", values.darkTheme, Palettes.dark.map { it.theme to it.name }) { new ->
            PreferencesModel.change { copy(darkTheme = new) }
        }
    }
    Section("Highlights") {
        Toggle("Highlight mentions", values.highlightsMentions) { copy(highlightsMentions = it) }
        if (values.highlightsMentions) {
            ColorLine(values.mentionColor, colors.redColor) { copy(mentionColor = it) }
        }
        Toggle("Highlight my messages", values.highlightsOwn) { copy(highlightsOwn = it) }
        if (values.highlightsOwn) ColorLine(values.ownColor, colors.greenColor) { copy(ownColor = it) }
    }
    Section(
        "Tabs",
        "Needs an account. A tab moves to the end of the online ones when its channel goes online or offline.",
    ) {
        Toggle("Keep online channels first", values.liveFirst) { copy(liveFirst = it) }
    }
}

@Composable
private fun ChatSettings(values: Preferences) {
    Messages(values)
    Section("Mentions", "For channels that are open but not on the screen.") {
        Toggle("Play a sound when mentioned", values.mentionSound) { copy(mentionSound = it) }
    }
    Section("Sending", "Duplicates get past Twitch's check for repeated messages.") {
        Toggle("Allow duplicate messages", values.allowsDuplicates) { copy(allowsDuplicates = it) }
    }
    Section("Screen") {
        Toggle("Keep the screen on", values.keepsScreenOn) { copy(keepsScreenOn = it) }
    }
}

@Composable
private fun Messages(values: Preferences) = Section("Messages") {
    Toggle("Lines between messages", values.lines) { copy(lines = it) }
    Toggle("Alternating background colors", values.alternates) { copy(alternates = it) }
    Toggle("Compact messages", values.compact) { copy(compact = it) }
    Toggle("Username colors in mentions", values.colorsMentions) { copy(colorsMentions = it) }
    Toggle("Adjust nickname colors", values.adjustsNames) { copy(adjustsNames = it) }
    val names = Names.entries.map {
        it to when (it) {
            Names.BOTH -> "Display name (login)"
            Names.DISPLAY_NAME -> "Display name"
            Names.LOGIN -> "Login"
        }
    }
    Choice("Usernames", values.names, names) { new -> PreferencesModel.change { copy(names = new) } }
    val times = remember {
        // A time that looks different in each style.
        val example = LocalDate.now().atTime(LocalTime.of(9, 5, 7)).atZone(ZoneId.systemDefault()).toInstant().toEpochMilli()
        TimeStyle.entries.map { it to (it.text(example.toULong()) ?: "Off") }
    }
    Choice("Timestamps", values.time, times) { new -> PreferencesModel.change { copy(time = new) } }
    val counts = listOf(200, 500, 1000, 2000, 5000).map { it to NumberFormat.getInstance().format(it) }
    Choice("Messages kept", values.maxRows, counts) { new -> PreferencesModel.change { copy(maxRows = new) } }
}

@Composable
private fun Previews(values: Preferences) = Section(
    footer = "With image previews, every link shown in the chat is checked for an image, so its site sees your IP address. " +
        "Turn on “Tap to show previews” to prevent that. Clips need an account.",
) {
    Toggle("Preview images", values.previewsImages) { copy(previewsImages = it) }
    if (values.previewsImages) {
        val sizes = listOf(1, 2, 5, 10, 20, 50, 100).map { it to "$it MB" }
        Choice("Max image size", values.maxImageSize, sizes) { new -> PreferencesModel.change { copy(maxImageSize = new) } }
    }
    Toggle("Preview clips", values.previewsClips) { copy(previewsClips = it) }
    if (values.previewsImages || values.previewsClips) {
        Toggle("Tap to show previews", values.previewsOnTap) { copy(previewsOnTap = it) }
    }
}

@Composable
private fun Emotes(values: Preferences) {
    Section {
        Toggle("Animate emotes", values.animatesEmotes) { copy(animatesEmotes = it) }
    }
    Section("Proxy", "The proxy is for 7TV, BetterTTV and FrankerFaceZ.") {
        Toggle("Enable proxy", values.usesProxy) { copy(usesProxy = it) }
    }
}

/**
 * The page with the users the account blocked, to unblock them. Their messages
 * are not there to do it from.
 */
@Composable
private fun BlockedUsers() {
    // `null` until they are loaded.
    var users by remember { mutableStateOf<List<Blocked>?>(null) }
    var error by remember { mutableStateOf<ModerationException?>(null) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(Unit) {
        try {
            users = client.blockedUsers()
        } catch (failed: ModerationException) {
            error = failed
        }
    }
    error?.let { failed ->
        Text(failed.explanation, Modifier.padding(16.dp), color = colors.red)
        if (failed.needsSignIn) TextButton(onClick = SignInModel::start) { Text("Sign in") }
    }
    val shown = users
    if (shown == null) {
        if (error == null) Text("Loading…", Modifier.padding(16.dp), color = colors.muted)
    } else if (shown.isEmpty()) {
        Text("You have blocked nobody.", Modifier.padding(16.dp), color = colors.muted)
    } else {
        Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(colors.field)) {
            for (user in shown) {
                Line(user.name.ifEmpty { user.login }) {
                    TextButton(onClick = {
                        scope.launch {
                            try {
                                client.setBlocked(user.userId, user.login, false)
                                users = users?.filter { it.userId != user.userId }
                            } catch (failed: ModerationException) {
                                error = failed
                            }
                        }
                    }) { Text("Unblock") }
                }
            }
        }
    }
}

@Composable
private fun Storage() {
    val context = LocalContext.current
    // In bytes. `null` until it is known.
    var size by remember { mutableStateOf<ULong?>(null) }
    var cleared by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { size = client.cacheSize() }
    Section(footer = "Saved emotes, badges, avatars and previews, downloaded again when needed.") {
        Line("Cache") {
            size?.let { Text(Formatter.formatShortFileSize(context, it.toLong()), color = colors.muted) }
        }
        val clear = Modifier.clickable(enabled = !cleared, role = Role.Button) {
            cleared = true
            // Goes on when the settings are closed.
            MainScope().launch {
                clearCache(context.applicationContext)
                size = client.cacheSize()
            }
        }
        Line(if (cleared) "Cache cleared" else "Clear cache", clear) {}
    }
}

@Composable
private fun About() {
    val context = LocalContext.current
    val size = with(LocalDensity.current) { 80.dp.roundToPx() }
    val icon = remember(size) {
        context.packageManager.getApplicationIcon(context.packageName).toBitmap(size, size).asImageBitmap()
    }
    val info = remember { context.packageManager.getPackageInfo(context.packageName, 0) }
    Column(Modifier.fillMaxWidth().padding(top = 16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Image(icon, null, Modifier.size(80.dp))
        Text("Purrly", Modifier.padding(top = 12.dp), fontWeight = FontWeight.SemiBold, fontSize = 22.sp)
        Text("Version ${info.versionName} (${info.longVersionCode})", color = colors.muted, fontSize = 14.sp)
    }
    Section {
        val pages = listOf(
            "Source code on GitHub" to "https://github.com/kindlycat/purrly",
            "Privacy policy" to "https://kindlycat.github.io/purrly/privacy.html",
            "Twitch's terms of service" to "https://www.twitch.tv/p/legal/terms-of-service/",
        )
        for ((title, address) in pages) {
            Line(title, Modifier.clickable(role = Role.Button) { openLink(context, address) }) {}
        }
    }
}

/** The sign-ins and the cache of the web pages stay. */
private suspend fun clearCache(context: Context) {
    client.clearCache()
    Previews.clear()
    Pictures.tryMissingAgain()
    // Copies of shared images.
    withContext(Dispatchers.IO) { File(context.cacheDir, "shared").deleteRecursively() }
}

@Composable
private fun Section(
    title: String? = null, footer: String? = null, isError: Boolean = false, content: @Composable ColumnScope.() -> Unit,
) {
    if (title == null) {
        Spacer(Modifier.height(20.dp))
    } else {
        Text(title, Modifier.padding(start = 16.dp, top = 20.dp, bottom = 6.dp), color = colors.muted, fontSize = 13.sp)
    }
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(colors.field), content = content)
    if (footer != null) {
        Text(
            footer, Modifier.padding(start = 16.dp, end = 16.dp, top = 6.dp),
            color = if (isError) colors.red else colors.muted, fontSize = 12.sp, lineHeight = 16.sp,
        )
    }
}

@Composable
private fun Line(title: String, modifier: Modifier = Modifier, icon: Int? = null, control: @Composable () -> Unit) {
    Row(
        modifier.fillMaxWidth().heightIn(min = 52.dp).padding(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) Icon(painterResource(icon), null, Modifier.padding(end = 8.dp), tint = colors.muted)
        Text(title, Modifier.weight(1f))
        control()
    }
}

@Composable
private fun Toggle(title: String, on: Boolean, change: Preferences.(Boolean) -> Preferences) =
    ToggleLine(title, on) { new -> PreferencesModel.change { change(new) } }

@Composable
private fun ToggleLine(title: String, on: Boolean, set: (Boolean) -> Unit) {
    // All of the line can be tapped.
    Line(title, Modifier.toggleable(on, role = Role.Switch, onValueChange = set)) {
        Switch(checked = on, onCheckedChange = null)
    }
}

@Composable
private fun Step(sign: String, label: String, enabled: Boolean, change: Preferences.() -> Preferences) {
    TextButton(onClick = { PreferencesModel.change(change) }, enabled = enabled) {
        Text(sign, fontSize = 22.sp)
    }
}

/** One of a few values, chosen in a menu. */
@Composable
private fun <T> Choice(title: String, chosen: T, values: List<Pair<T, String>>, choose: (T) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Line(title, Modifier.clickable { open = true }) {
        Box {
            Text(values.firstOrNull { it.first == chosen }?.second.orEmpty(), color = colors.muted)
            DropdownMenu(expanded = open, onDismissRequest = { open = false }, containerColor = colors.popup) {
                for ((value, name) in values) {
                    DropdownMenuItem(
                        text = { Text(name) },
                        onClick = {
                            open = false
                            choose(value)
                        },
                        trailingIcon = {
                            if (value == chosen) Icon(painterResource(R.drawable.check), "Chosen", Modifier.size(18.dp))
                        },
                    )
                }
            }
        }
    }
}

/** Chooses a colour. `standard` is the one of the theme. */
@Composable
private fun ColorLine(chosen: Int?, standard: Int, change: Preferences.(Int?) -> Preferences) {
    var open by remember { mutableStateOf(false) }
    Line("Color", Modifier.clickable { open = true }) {
        if (chosen != null) {
            IconButton(onClick = { PreferencesModel.change { change(null) } }) {
                Icon(painterResource(R.drawable.undo), "Reset", Modifier.size(20.dp))
            }
        }
        Box(
            Modifier.size(28.dp).clip(CircleShape).background(Color(chosen ?: standard))
                .border(1.dp, colors.border, CircleShape),
        )
    }
    if (open) ColorDialog(chosen ?: standard, { open = false }) { new -> PreferencesModel.change { change(new) } }
}

@Composable
private fun ColorDialog(color: Int, close: () -> Unit, choose: (Int) -> Unit) {
    // Kept apart: a grey has no hue, which would be lost on the way to it.
    var parts by remember { mutableStateOf(FloatArray(3).also { android.graphics.Color.colorToHSV(color, it) }) }
    AlertDialog(
        onDismissRequest = close,
        confirmButton = {
            TextButton(onClick = {
                choose(android.graphics.Color.HSVToColor(parts))
                close()
            }) { Text("Choose") }
        },
        dismissButton = { TextButton(onClick = close) { Text("Cancel") } },
        text = {
            Column {
                Box(
                    Modifier.fillMaxWidth().height(56.dp).clip(RoundedCornerShape(12.dp))
                        .background(Color(android.graphics.Color.HSVToColor(parts))),
                )
                for ((index, name) in listOf("Hue", "Saturation", "Brightness").withIndex()) {
                    Text(name, Modifier.padding(top = 12.dp), color = colors.muted, fontSize = 13.sp)
                    val slider = remember {
                        SliderState(parts[index], trackRange = if (index == 0) 0f..360f else 0f..1f)
                    }
                    slider.value = parts[index]
                    Slider(slider, onValueChange = { new -> parts = parts.copyOf().also { it[index] = new } })
                }
            }
        },
    )
}
