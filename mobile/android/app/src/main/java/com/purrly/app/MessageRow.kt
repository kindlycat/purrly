package com.purrly.app

import android.annotation.SuppressLint
import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.viewinterop.AndroidView
import uniffi.purrly_ffi.Row

/** For the messages in a sheet, where links have no previews. */
fun Preferences.inSheet() = copy(previewsImages = false, previewsClips = false, lines = false)

/**
 * A message laid out like those of the chat. Shows at most so many `lines`, or
 * all of them if that is 0, and tells whether that was not enough.
 */
@Composable
fun MessageRow(
    row: Row, preferences: Preferences, modifier: Modifier = Modifier, lines: Int = 0, taps: Boolean = true,
    isCut: (Boolean) -> Unit = {},
) {
    val palette = colors
    // Follows the text size of the phone, too.
    LocalConfiguration.current
    AndroidView(
        modifier = modifier,
        factory = { MessageRowView(it) },
        update = {
            it.told = isCut
            it.set(row, preferences, palette, lines, taps)
        },
    )
}

@SuppressLint("ViewConstructor")
private class MessageRowView(context: Context) : RowView(context) {
    private data class Content(
        val row: Row, val preferences: Preferences, val palette: Palette, val lines: Int, val fontScale: Float,
    )

    /** Told whether there was no room for all of the text. */
    var told: (Boolean) -> Unit = {}
    private var content: Content? = null
    private var laidOut: Pair<Content, Int>? = null

    init {
        followPictures(loaded = ::invalidate, step = ::step)
    }

    fun set(row: Row, preferences: Preferences, palette: Palette, lines: Int, taps: Boolean) {
        val new = Content(row, preferences, palette, lines, resources.configuration.fontScale)
        if (taps) {
            setOnClickListener { _ -> this.row?.linkAt(touched.first, touched.second)?.let { openLink(context, it) } }
        } else {
            setOnClickListener(null)
        }
        isClickable = taps
        if (new == content) return
        content = new
        requestLayout()
    }

    override fun onMeasure(width: Int, height: Int) {
        val content = content
        val room = MeasureSpec.getSize(width)
        if (content != null && room > 0 && laidOut != content to room) {
            laidOut = content to room
            val new = LaidRow(content.row, lookOf(context, room, content.preferences, content.palette), content.lines)
            take(new, odd = false, background = content.palette.fieldColor)
            // Not while the views are laid out.
            post { if (row === new) told(new.isCut) }
        }
        super.onMeasure(width, height)
    }
}
