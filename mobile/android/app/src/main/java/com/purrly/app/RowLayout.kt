package com.purrly.app

import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.text.LineBreaker
import android.graphics.Typeface
import android.text.Layout
import android.text.Spannable
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.StaticLayout
import android.text.TextPaint
import android.text.TextUtils
import android.text.style.ForegroundColorSpan
import android.text.style.RelativeSizeSpan
import android.text.style.ReplacementSpan
import android.text.style.StyleSpan
import uniffi.purrly_ffi.EmoteSize
import uniffi.purrly_ffi.HoldStatus
import uniffi.purrly_ffi.Part
import uniffi.purrly_ffi.Row
import uniffi.purrly_ffi.RowKind
import uniffi.purrly_ffi.emoteSize
import kotlin.math.ceil
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** What the rows look like. */
data class Look(
    val width: Int,
    val preferences: Preferences,
    val palette: Palette,
    /** Pixels to a dp. */
    val density: Float,
    /** In pixels. */
    val fontSize: Float,
)

/** The room for an emote that is so large without its `effects`. */
fun sizeOf(effects: UInt, width: Float, height: Float): EmoteSize =
    if (effects == 0u) EmoteSize(width, height, 0f, 0f) else emoteSize(effects, width, height)

/** A link in a row. */
private class Link(val url: String)

/** A user's name in a row, as they are to be mentioned. */
private class Name(val name: String)

/**
 * A row of the chat with its text laid out, so that showing it is quick. Not
 * changed after it was made, so it can be handed to the main thread. Shows at
 * most so many `lines`, or all of them if that is 0.
 */
class LaidRow(val row: Row, val look: Look, lines: Int = 0) {
    /** A picture in the text, with the room that a movement takes around it. */
    class Placed(val url: String, val effects: UInt, val room: RectF)

    val height: Int

    /** Whether there was no room for all of the text. */
    val isCut: Boolean
    val pictures: List<Placed>

    /** Below the text. */
    val blocks: List<PreviewBlock>

    /** To be looked up when the row is shown. */
    val links: List<String>
    private val layout: Layout
    private val left = 6 * look.density
    private val top = (if (look.preferences.compact) 1 else 4) * look.density

    init {
        val text = RowText(row, look)
        val width = max(1, look.width - (2 * left).toInt())
        layout = StaticLayout.Builder.obtain(text.string, 0, text.string.length, text.paint, width)
            .setIncludePad(false)
            .setBreakStrategy(LineBreaker.BREAK_STRATEGY_SIMPLE)
            .setHyphenationFrequency(Layout.HYPHENATION_FREQUENCY_NONE)
            .apply { if (lines > 0) setMaxLines(lines).setEllipsize(TextUtils.TruncateAt.END) }
            .build()
        val last = layout.lineCount - 1
        val ellipsis = if (lines > 0 && layout.getEllipsisCount(last) > 0) layout.getEllipsisStart(last) else -1
        // Where the text ends that is seen.
        val end = if (ellipsis >= 0) layout.getLineStart(last) + ellipsis else layout.getLineEnd(last)
        isCut = lines > 0 && end < text.string.length
        val found = PreviewBlock.blocks(row, look, left, top + layout.height, width.toFloat())
        blocks = found.blocks
        links = found.links
        height = ceil((blocks.lastOrNull()?.let { it.frame.bottom + 2 * look.density } ?: (top + layout.height)) + top)
            .toInt()
        pictures = text.pictures.filter { it.at < end }.map { picture ->
            val line = layout.getLineForOffset(picture.at)
            var x = layout.getPrimaryHorizontal(picture.at)
            // In text from right to left, the room is left of where it starts.
            if (layout.isRtlCharAt(picture.at)) x -= picture.room.width
            // Emotes over one another are centred on each other.
            val centre = left + x + picture.room.width / 2
            val middle = top + layout.getLineBaseline(line) - text.capHeight / 2
            val size = picture.size
            val across = size.width / 2 + size.marginX
            val up = size.height / 2 + size.marginY
            Placed(picture.url, picture.effects, RectF(centre - across, middle - up, centre + across, middle + up))
        }
    }

    fun draw(canvas: Canvas) {
        canvas.save()
        canvas.translate(left, top)
        layout.draw(canvas)
        canvas.restore()
    }

    fun linkAt(x: Float, y: Float): String? = spanAt<Link>(x, y)?.url

    fun nameAt(x: Float, y: Float): String? = spanAt<Name>(x, y)?.name

    private inline fun <reified T : Any> spanAt(x: Float, y: Float): T? {
        // With an ellipsis it is no `Spannable`.
        val text = layout.text as Spanned
        val line = layout.getLineForVertical((y - top).toInt())
        val slack = 8 * look.density
        if (x - left < layout.getLineLeft(line) - slack || x - left > layout.getLineRight(line) + slack) return null
        val offset = layout.getOffsetForHorizontal(line, x - left)
        // The offset is the nearest place between two characters.
        val before = x - left < layout.getPrimaryHorizontal(offset)
        val at = if (before) max(0, offset - 1) else min(offset, text.length - 1)
        return text.getSpans(at, at + 1, T::class.java).firstOrNull()
    }
}

/** Room in the text for a picture, shared with those drawn over it. */
private class Room(var width: Float, var height: Float, private val capHeight: Float) : ReplacementSpan() {
    override fun getSize(paint: Paint, text: CharSequence?, start: Int, end: Int, metrics: Paint.FontMetricsInt?): Int {
        if (metrics != null) {
            paint.getFontMetricsInt(metrics)
            // Centred on the capital letters.
            val above = ((height + capHeight) / 2).roundToInt()
            val below = ((height - capHeight) / 2).roundToInt()
            metrics.ascent = min(metrics.ascent, -above)
            metrics.descent = max(metrics.descent, below)
            metrics.top = min(metrics.top, metrics.ascent)
            metrics.bottom = max(metrics.bottom, metrics.descent)
        }
        return ceil(width).toInt()
    }

    override fun draw(
        canvas: Canvas, text: CharSequence?, start: Int, end: Int, x: Float,
        top: Int, y: Int, bottom: Int, paint: Paint,
    ) {}
}

/** Draws `↪` itself: phones show the character as an emoji, whatever follows it. */
private class ReplyArrow(private val color: Int) : ReplacementSpan() {
    override fun getSize(paint: Paint, text: CharSequence?, start: Int, end: Int, metrics: Paint.FontMetricsInt?): Int {
        if (metrics != null) paint.getFontMetricsInt(metrics)
        return ceil(paint.textSize).toInt()
    }

    override fun draw(
        canvas: Canvas, text: CharSequence?, start: Int, end: Int, x: Float,
        top: Int, y: Int, bottom: Int, paint: Paint,
    ) {
        val size = paint.textSize
        val brush = Paint(Paint.ANTI_ALIAS_FLAG).also {
            it.color = color
            it.style = Paint.Style.STROKE
            it.strokeWidth = size * 0.085f
        }
        // The hook on top, and the shaft below it.
        val hook = Path().apply {
            moveTo(x + size * 0.34f, y - size * 0.73f)
            arcTo(x + size * 0.08f, y - size * 0.73f, x + size * 0.49f, y - size * 0.34f, 270f, -180f, false)
            lineTo(x + size * 0.68f, y - size * 0.34f)
        }
        canvas.drawPath(hook, brush)
        val head = Path().apply {
            moveTo(x + size * 0.65f, y - size * 0.56f)
            lineTo(x + size * 0.88f, y - size * 0.34f)
            lineTo(x + size * 0.65f, y - size * 0.12f)
            close()
        }
        brush.style = Paint.Style.FILL
        canvas.drawPath(head, brush)
    }
}

/** The text of a row, with room for its pictures. */
private class RowText(row: Row, private val look: Look) {
    class Picture(val at: Int, val url: String, val effects: UInt, val size: EmoteSize, val room: Room)

    val string = SpannableStringBuilder()
    val pictures = mutableListOf<Picture>()
    private val palette = look.palette
    val paint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
        textSize = look.fontSize
        color = palette.textColor
    }
    val capHeight = Rect().also { paint.getTextBounds("H", 0, 1, it) }.height().toFloat()
    private val emoteHeight = (look.fontSize * 28 / 15).roundToInt().toFloat()

    init {
        add(row)
    }

    private fun add(row: Row) {
        val muted = palette.mutedColor
        // Headings, in the order of the desktop app.
        row.hold?.let { hold ->
            add("AutoMod ", look.readableOn(row, palette.purpleColor), small = true)
            add("held a message for reason: ${hold.reason}", muted, small = true)
            when (hold.status) {
                HoldStatus.PENDING -> {}
                HoldStatus.ALLOWED -> add(" · Allowed", muted, small = true)
                HoldStatus.DENIED -> add(" · Denied", muted, small = true)
                HoldStatus.EXPIRED -> add(" · Expired", muted, small = true)
            }
            add("\n", muted, small = true)
        }
        val kind = row.kind
        if (kind is RowKind.Announcement) add("Announcement\n", look.labelColor(row), small = true)
        if (kind is RowKind.Event) {
            if (kind.raid) add("Raid\n", look.labelColor(row), small = true)
            // Without a message, the description is the row itself.
            if (row.text.isNotEmpty()) add(kind.text + "\n", muted, small = true)
        }
        if (row.first && !row.own) add("First time chatter\n", muted, small = true)
        row.reply?.let { reply ->
            // On a single line, as much as there is room for.
            val small = TextPaint(paint).apply { textSize = look.fontSize * SMALL }
            val line = "↪ ${reply.name}: ${reply.text}".replace('\n', ' ')
            // A little less than the width, as it is measured without its style.
            val room = look.width - 14 * look.density
            val start = string.length
            add(TextUtils.ellipsize(line, small, room, TextUtils.TruncateAt.END).toString() + "\n", muted, small = true)
            span(ReplyArrow(muted), start, start + 1)
        }
        look.preferences.time.text(row.time)?.let { add("$it ", muted, small = true) }
        var color = palette.textColor
        when (kind) {
            is RowKind.Notice -> color = muted
            is RowKind.Event -> if (row.text.isEmpty()) return add(kind.text, color)
            is RowKind.Action -> color = nameColor(row.color)
            else -> {}
        }
        if (kind !is RowKind.Notice) {
            val side = (look.fontSize * 1.2f).roundToInt().toFloat()
            for (badge in row.badges) {
                picture(badge, 0u, EmoteSize(side, side, 0f, 0f))
                add(" ", color, small = true)
            }
            val start = string.length
            add(row.name, nameColor(row.color), bold = true)
            row.mentionName?.let { mark(Name(it), start) }
            add(if (kind is RowKind.Action) " " else ": ", nameColor(row.color), bold = true)
        }
        val start = string.length
        add(row.parts, color)
        // What AutoMod found blocked in it.
        for (term in row.hold?.blocked.orEmpty().filter { it.isNotEmpty() }) {
            var found = string.indexOf(term, start)
            while (found >= 0) {
                val red = look.readableOn(row, palette.redColor)
                span(ForegroundColorSpan(red), found, found + term.length)
                found = string.indexOf(term, found + term.length)
            }
        }
    }

    private fun add(parts: List<Part>, color: Int) {
        // Where the last emote is, for overlays.
        var last: Picture? = null
        for (part in parts) {
            when (part) {
                is Part.Text -> {
                    add(part.text, color)
                    if (part.text.isNotBlank()) last = null
                }
                is Part.Link -> {
                    val start = string.length
                    add(part.text, palette.linkColor)
                    mark(Link(part.url), start)
                    last = null
                }
                is Part.Mention -> {
                    val start = string.length
                    add(part.text, part.color?.takeIf { look.preferences.colorsMentions }?.let { nameColor(it) } ?: color, bold = true)
                    part.name?.let { mark(Name(it), start) }
                    last = null
                }
                is Part.Emote -> {
                    val ratio = if (part.height > 0u) part.width.toFloat() / part.height.toFloat() else 1f
                    val size = sizeOf(part.effects, (emoteHeight * min(ratio, 6f)).roundToInt().toFloat(), emoteHeight)
                    val under = last
                    if (part.overlay && under != null) {
                        val room = under.room
                        room.width = max(room.width, size.width)
                        room.height = max(room.height, size.height)
                        pictures.add(Picture(under.at, part.url, part.effects, size, room))
                    } else {
                        last = picture(part.url, part.effects, size)
                    }
                }
            }
        }
    }

    private fun picture(url: String, effects: UInt, size: EmoteSize): Picture {
        val at = string.length
        val room = Room(size.width, size.height, capHeight)
        string.append('\uFFFC')
        span(room, at, at + 1)
        return Picture(at, url, effects, size, room).also { pictures.add(it) }
    }

    private fun add(text: String, color: Int, small: Boolean = false, bold: Boolean = false) {
        val start = string.length
        string.append(text)
        span(ForegroundColorSpan(color), start, string.length)
        if (small) span(RelativeSizeSpan(SMALL), start, string.length)
        if (bold) span(StyleSpan(Typeface.BOLD), start, string.length)
    }

    private fun mark(mark: Any, start: Int) = span(mark, start, string.length)

    private fun span(span: Any, start: Int, end: Int) {
        string.setSpan(span, start, end, Spannable.SPAN_EXCLUSIVE_EXCLUSIVE)
    }

    private fun nameColor(rgb: UInt?): Int =
        rgb?.let { look.preferences.nameColor(it, palette.backgroundColor) } ?: palette.mutedColor

    private companion object {
        const val SMALL = 0.85f
    }
}
