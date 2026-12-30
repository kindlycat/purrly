package com.purrly.app

import android.annotation.SuppressLint
import android.content.Context
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.viewinterop.AndroidView
import uniffi.purrly_ffi.Part
import uniffi.purrly_ffi.Row

/** For the messages in a sheet, where links have no previews. */
fun Preferences.inSheet() = copy(previewsImages = false, previewsClips = false, lines = false)

/**
 * A message laid out like those of the chat. Shows at most so many `lines`, or
 * all of them if that is 0, and tells whether that was not enough.
 *
 * With the `chat` of a thread, it has the background that it would have there,
 * `odd` or not, and takes taps and long presses like there.
 */
@Composable
fun MessageRow(
    row: Row, preferences: Preferences, modifier: Modifier = Modifier, lines: Int = 0, taps: Boolean = true,
    chat: Chat? = null, odd: Boolean = false, isCut: (Boolean) -> Unit = {},
) {
    val palette = colors
    // Follows the text size of the phone, too.
    LocalConfiguration.current
    AndroidView(
        modifier = modifier,
        factory = { MessageRowView(it) },
        update = {
            it.told = isCut
            it.set(row, preferences, palette, lines, taps, chat, odd)
        },
    )
}

@SuppressLint("ViewConstructor")
private class MessageRowView(context: Context) : RowView(context) {
    private data class Content(
        val row: Row, val preferences: Preferences, val palette: Palette, val lines: Int, val fontScale: Float,
        /** `null` outside of a thread. */
        val odd: Boolean?,
    )

    /** Told whether there was no room for all of the text. */
    var told: (Boolean) -> Unit = {}
    private var content: Content? = null
    private var laidOut: Pair<Content, Int>? = null
    private val previewChanged: (String) -> Unit = { url ->
        if (content?.row?.parts.orEmpty().any { it is Part.Link && it.url == url }) {
            laidOut = null
            requestLayout()
        }
    }

    init {
        followPictures(loaded = ::invalidate, step = ::step)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        Previews.listeners.add(previewChanged)
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        Previews.listeners.remove(previewChanged)
    }

    fun set(row: Row, preferences: Preferences, palette: Palette, lines: Int, taps: Boolean, chat: Chat?, odd: Boolean) {
        val new = Content(
            row, preferences, palette, lines, resources.configuration.fontScale, odd.takeIf { chat != null },
        )
        if (chat != null) {
            setOnClickListener { _ -> tap(chat) { chat.thread = null } }
            setOnLongClickListener { _ ->
                chat.menu = this.row?.row
                true
            }
        } else if (taps) {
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
            val background = content.palette.fieldColor.takeIf { content.odd == null }
            take(new, content.odd == true, background)
            // Not while the views are laid out.
            post { if (row === new) told(new.isCut) }
        }
        super.onMeasure(width, height)
    }
}
