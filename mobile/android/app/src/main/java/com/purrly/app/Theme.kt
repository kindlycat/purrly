package com.purrly.app

import android.content.res.Configuration
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.Color
import uniffi.purrly_ffi.Highlight
import uniffi.purrly_ffi.HighlightColors
import uniffi.purrly_ffi.Row
import uniffi.purrly_ffi.Theme
import uniffi.purrly_ffi.highlightColors
import uniffi.purrly_ffi.readableColor
import uniffi.purrly_ffi.themeColors

/** The colours of a theme from the core, as `0xaarrggbb` and for Compose. */
class Palette(val theme: Theme) {
    private val core = themeColors(theme)
    val name get() = core.name
    val isDark get() = core.isDark
    val textColor = opaque(core.text)
    val mutedColor = opaque(core.muted)
    val linkColor = opaque(core.link)
    val redColor = opaque(core.red)
    val greenColor = opaque(core.green)
    val purpleColor = opaque(core.purple)
    val backgroundColor = opaque(core.background)
    val otherColor = opaque(core.other)
    val fieldColor = opaque(core.field)
    val separatorColor = opaque(core.separator)

    val text = Color(textColor)
    val muted = Color(mutedColor)
    val link = Color(linkColor)
    val red = Color(redColor)
    val blue = Color(opaque(core.blue))
    val purple = Color(purpleColor)
    val yellow = Color(opaque(core.yellow))
    val border = Color(opaque(core.border))
    val secondary = Color(opaque(core.secondary))
    val popup = Color(opaque(core.popup))
    val background = Color(backgroundColor)
    val field = Color(fieldColor)
    val separator = Color(separatorColor)
    val notice = Color(opaque(core.notice))
    val noticeBorder = Color(opaque(core.noticeBorder))
    val noticeControl = Color(opaque(core.noticeControl))
}

/** The palettes of all themes. */
object Palettes {
    private val all = Theme.entries.associateWith(::Palette)
    val light = all.values.filter { !it.isDark }
    val dark = all.values.filter { it.isDark }

    operator fun get(theme: Theme) = all.getValue(theme)
}

private fun opaque(rgb: UInt): Int = (0xff000000u or rgb).toInt()

/** What the core takes for a colour. */
private val Int.rgb get() = toUInt() and 0xffffffu

/** The colour of a user's name, made readable on `background` if that is wanted. */
fun Preferences.nameColor(rgb: UInt, background: Int): Int =
    opaque(if (adjustsNames) readableColor(rgb, background.rgb) else rgb)

/** Behind a row. Every other one is `odd`. */
fun Look.background(row: Row, odd: Boolean): Int =
    highlight(row)?.let { opaque(it.background) }
        ?: if (odd && preferences.alternates) palette.otherColor else palette.backgroundColor

/** The colour of the label above an announcement or a raid, on its highlight. */
fun Look.labelColor(row: Row): Int = highlight(row)?.let { opaque(it.label) } ?: palette.mutedColor

/** `color`, made readable on the highlight of a row. */
fun Look.readableOn(row: Row, color: Int): Int =
    opaque(readableColor(color.rgb, highlight(row)?.background ?: palette.backgroundColor.rgb))

/** Of a row that stands out, unless the user does not want that. */
private fun Look.highlight(row: Row): HighlightColors? {
    val highlight = row.highlight ?: return null
    val chosen = when (highlight) {
        is Highlight.Own -> if (preferences.highlightsOwn) preferences.ownColor else return null
        is Highlight.Mention -> if (preferences.highlightsMentions) preferences.mentionColor else return null
        else -> null
    }
    return highlightColors(palette.theme, highlight, chosen?.rgb)
}

/**
 * Not a value of this file: that would be made with the first palette, which uses
 * the functions above, when there is no theme yet.
 */
private object Current {
    var palette by mutableStateOf(Palettes[Theme.LATTE])
}

/** The colours in use. */
val colors get() = Current.palette

private var phoneIsDark = false

/** Learns whether the phone is in light or dark mode. */
fun followMode(configuration: Configuration) {
    phoneIsDark = configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
    updateColors()
}

/** Takes the theme that the settings say. */
fun updateColors() {
    val values = PreferencesModel.values
    val dark = when (values.scheme) {
        Scheme.AUTO -> phoneIsDark
        Scheme.LIGHT -> false
        Scheme.DARK -> true
    }
    Current.palette = Palettes[if (dark) values.darkTheme else values.lightTheme]
}
