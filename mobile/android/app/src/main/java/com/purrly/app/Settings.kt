package com.purrly.app

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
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
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.purrly_ffi.Names
import uniffi.purrly_ffi.isProxyAddress
import java.text.NumberFormat
import java.time.LocalDate
import java.time.LocalTime
import java.time.ZoneId

@Composable
fun SettingsScreen(close: () -> Unit) {
    BackHandler(onBack = close)
    val values = PreferencesModel.values
    Column(Modifier.fillMaxSize()) {
        Row(Modifier.padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Settings", Modifier.weight(1f), fontWeight = FontWeight.SemiBold, fontSize = 20.sp)
            IconButton(onClick = close) { Icon(painterResource(R.drawable.close), "Close") }
        }
        Column(
            Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, bottom = 24.dp),
        ) {
            Look(values)
            Section(
                "Tabs",
                "Needs an account. A tab moves to the end of the online ones when its channel goes online or offline.",
            ) {
                Toggle("Keep online channels first", values.liveFirst) { copy(liveFirst = it) }
            }
            Messages(values)
            Previews(values)
            Section(
                "Chat",
                "The sound is for channels that are open but not on the screen. " +
                    "Duplicates get past Twitch's check for repeated messages.",
            ) {
                Toggle("Play a sound when mentioned", values.mentionSound) { copy(mentionSound = it) }
                Toggle("Allow duplicate messages", values.allowsDuplicates) { copy(allowsDuplicates = it) }
            }
            Emotes(values)
            Section("Player") {
                Choice("Player", Screen.player, listOf(PlayerKind.TWITCH to "Twitch", PlayerKind.NATIVE to "Native")) {
                    Screen.player = it
                }
                if (Screen.player == PlayerKind.TWITCH) {
                    ToggleLine("Restyle Twitch's overlay", Screen.stylesPlayer) { Screen.stylesPlayer = it }
                }
            }
        }
    }
}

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
    "Previews",
    "With image previews, every link shown in the chat is checked for an image, so its site sees your IP address. " +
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
    // The address of the proxy as it is typed.
    var proxy by remember { mutableStateOf(values.proxy) }
    val typed by rememberUpdatedState(proxy)

    // Not at every letter: a change connects anew.
    fun useProxy() {
        val address = typed.trim()
        if (isProxyAddress(address)) PreferencesModel.change { copy(proxy = address) }
    }
    DisposableEffect(Unit) { onDispose { useProxy() } }
    val bad = values.usesProxy && !isProxyAddress(proxy.trim())
    Section(
        "Emotes",
        if (bad) {
            "Must be an http:// or https:// address with a host and no path."
        } else {
            "The proxy is for 7TV, BetterTTV and FrankerFaceZ."
        },
        isError = bad,
    ) {
        Toggle("Animate emotes", values.animatesEmotes) { copy(animatesEmotes = it) }
        Toggle("Enable proxy", values.usesProxy) { copy(usesProxy = it) }
        if (values.usesProxy) {
            val focus = LocalFocusManager.current
            OutlinedTextField(
                value = proxy,
                onValueChange = { proxy = it },
                modifier = Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, bottom = 12.dp),
                label = { Text("Address") },
                singleLine = true,
                isError = bad,
                keyboardOptions = KeyboardOptions(
                    capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false,
                    keyboardType = KeyboardType.Uri, imeAction = ImeAction.Done,
                ),
                keyboardActions = KeyboardActions(onDone = {
                    useProxy()
                    focus.clearFocus()
                }),
            )
        }
    }
}

@Composable
private fun Section(
    title: String, footer: String? = null, isError: Boolean = false, content: @Composable ColumnScope.() -> Unit,
) {
    Text(title, Modifier.padding(start = 16.dp, top = 20.dp, bottom = 6.dp), color = colors.muted, fontSize = 13.sp)
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(colors.field), content = content)
    if (footer != null) {
        Text(
            footer, Modifier.padding(start = 16.dp, end = 16.dp, top = 6.dp),
            color = if (isError) colors.red else colors.muted, fontSize = 12.sp, lineHeight = 16.sp,
        )
    }
}

@Composable
private fun Line(title: String, modifier: Modifier = Modifier, control: @Composable () -> Unit) {
    Row(
        modifier.fillMaxWidth().heightIn(min = 52.dp).padding(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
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
                    Slider(
                        value = parts[index],
                        onValueChange = { new -> parts = parts.copyOf().also { it[index] = new } },
                        valueRange = if (index == 0) 0f..360f else 0f..1f,
                    )
                }
            }
        },
    )
}
