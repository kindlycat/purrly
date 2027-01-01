package com.purrly.app

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.ImageDecoder
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Typeface
import android.os.SystemClock
import android.text.Layout
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.StaticLayout
import android.text.TextPaint
import android.text.TextUtils
import android.text.style.ForegroundColorSpan
import android.text.style.StyleSpan
import android.util.LruCache
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.purrly_ffi.ClipCard
import uniffi.purrly_ffi.LinkPreview
import uniffi.purrly_ffi.Part
import uniffi.purrly_ffi.PreviewException
import uniffi.purrly_ffi.Row
import uniffi.purrly_ffi.RowKind
import java.io.File
import java.util.concurrent.CopyOnWriteArraySet
import kotlin.math.ceil
import kotlin.math.max
import kotlin.math.min

/** What is known about the links in messages. Used from several threads. */
object Previews {
    sealed interface State {
        data object Loading : State

        /** `null` when there is nothing to show. */
        class Known(val preview: LinkPreview?) : State
        class Failed(val at: Long) : State
    }

    /** Told the address of a link that is to be shown in another way. */
    val listeners = CopyOnWriteArraySet<(String) -> Unit>()

    private val scope = MainScope()
    private val states = HashMap<String, State>()

    /** The links that the user tapped to see. */
    private val asked = HashSet<String>()

    fun state(url: String, maxSize: Int): State? = synchronized(states) { states[key(url, maxSize)] }

    fun isAsked(url: String): Boolean = synchronized(states) { url in asked }

    /** The user wants to see them. */
    fun ask(urls: List<String>) {
        synchronized(states) { asked.addAll(urls) }
        for (url in urls) tell(url)
    }

    /** What was looked up is looked up again. Only for the main thread. */
    fun clear() {
        synchronized(states) { states.clear() }
        PreviewPictures.tryAgain()
    }

    /** Its file is gone: the system may empty the cache. So it is looked up again. */
    fun forget(url: String) {
        synchronized(states) {
            states.entries.removeAll { (key, state) -> state is State.Known && key.substringAfter(' ') == url }
        }
        tell(url)
    }

    /** Unless that was done already. */
    fun load(url: String, maxSize: Int) {
        val key = key(url, maxSize)
        synchronized(states) {
            when (val state = states[key]) {
                is State.Loading, is State.Known -> return
                is State.Failed -> if (SystemClock.elapsedRealtime() - state.at < 30_000) return
                null -> {}
            }
            if (states.size > 2000) states.clear()
            states[key] = State.Loading
        }
        scope.launch {
            val state = try {
                State.Known(client.preview(url, maxSize.toUInt()))
            } catch (_: PreviewException) {
                State.Failed(SystemClock.elapsedRealtime())
            }
            synchronized(states) { states[key] = state }
            tell(url)
        }
    }

    private fun tell(url: String) = listeners.forEach { it(url) }

    /** Another limit may give another answer. */
    private fun key(url: String, maxSize: Int) = "$maxSize $url"
}

/** Something below the text of a message, for its links. */
class PreviewBlock private constructor(
    val kind: Kind,
    /** Where a tap leads. */
    val url: String?,
    val frame: RectF,
    private val look: Look,
    private val text: Layout?,
) {
    sealed interface Kind {
        /** Loads the previews of these links after a tap. */
        class Button(val links: List<String>) : Kind
        data object Note : Kind
        class Image(val file: String) : Kind
        class Clip(val picture: String?) : Kind
    }

    class Found(val blocks: List<PreviewBlock>, val links: List<String>)

    fun draw(canvas: Canvas, paint: Paint) {
        val corner = 8 * look.density
        paint.color = look.palette.fieldColor
        val middle = text?.let { frame.centerY() - it.height / 2 } ?: 0f
        when (kind) {
            is Kind.Button -> {
                canvas.drawRoundRect(frame, frame.height() / 2, frame.height() / 2, paint)
                write(canvas, frame.left, middle)
            }
            is Kind.Note -> write(canvas, frame.left, middle)
            is Kind.Image -> {
                canvas.drawRoundRect(frame, corner, corner, paint)
                draw(canvas, paint, kind.file, frame, corner)
            }
            is Kind.Clip -> {
                canvas.drawRoundRect(frame, corner, corner, paint)
                val picture = RectF(frame.left, frame.top, frame.left + clipWidth(look), frame.bottom)
                kind.picture?.let { draw(canvas, paint, it, picture, corner) }
                write(canvas, picture.right + corner, middle)
            }
        }
    }

    private fun write(canvas: Canvas, x: Float, y: Float) {
        canvas.save()
        canvas.translate(x, y)
        text?.draw(canvas)
        canvas.restore()
    }

    /** Fills `room` with the middle of the picture. */
    private fun draw(canvas: Canvas, paint: Paint, file: String, room: RectF, corner: Float) {
        val picture = PreviewPictures.picture(file, url, ceil(max(room.width(), room.height())).toInt()) ?: return
        val scale = max(room.width() / picture.width, room.height() / picture.height)
        val width = min(picture.width, (room.width() / scale).toInt())
        val height = min(picture.height, (room.height() / scale).toInt())
        val left = (picture.width - width) / 2
        val top = (picture.height - height) / 2
        canvas.save()
        canvas.clipPath(Path().apply { addRoundRect(room, corner, corner, Path.Direction.CW) })
        canvas.drawBitmap(picture, Rect(left, top, left + width, top + height), room, paint)
        canvas.restore()
    }

    companion object {
        private const val CLIP_HEIGHT = 64

        private fun clipWidth(look: Look) = CLIP_HEIGHT * look.density * 16 / 9

        /** The blocks for `row`, from `top` on, and the links that are to be looked up. */
        fun blocks(row: Row, look: Look, left: Float, top: Float, width: Float): Found {
            val none = Found(emptyList(), emptyList())
            // A notice may quote a deleted message.
            if (row.kind is RowKind.Notice || row.deleted) return none
            val preferences = look.preferences
            val links = row.parts.filterIsInstance<Part.Link>()
                .filter { if (it.clip) preferences.previewsClips else preferences.previewsImages }
                .distinctBy { it.url }
            if (links.isEmpty()) return none
            val urls = links.map { it.url }
            val blocks = mutableListOf<PreviewBlock>()
            var y = top
            fun add(kind: Kind, url: String?, width: Float, height: Float, text: Layout? = null) {
                y += 5 * look.density
                blocks.add(PreviewBlock(kind, url, RectF(left, y, left + width, y + height), look, text))
                y += height
            }
            fun note(text: String, url: String?) =
                add(Kind.Note, url, width, 20 * look.density, look.lay(text, look.palette.mutedColor, width))
            if (preferences.previewsOnTap && !urls.all(Previews::isAsked)) {
                val room = min(width, 130 * look.density)
                val text = look.lay("Show preview", look.palette.textColor, room, Layout.Alignment.ALIGN_CENTER)
                add(Kind.Button(urls), null, room, 32 * look.density, text)
                return Found(blocks, emptyList())
            }
            var loading = false
            var hasImage = false
            for (link in links) {
                if (!link.clip && hasImage) continue
                when (val state = Previews.state(link.url, preferences.maxImageSize)) {
                    null, is Previews.State.Loading -> loading = true
                    is Previews.State.Failed -> {}
                    is Previews.State.Known -> when (val preview = state.preview) {
                        null -> {}
                        is LinkPreview.Clip -> {
                            val clip = preview.clip
                            val room = width - clipWidth(look) - 16 * look.density
                            add(Kind.Clip(clip.picture), link.url, width, CLIP_HEIGHT * look.density, look.lay(clip, room))
                        }
                        is LinkPreview.TooLarge -> {
                            // Rounded up, so that it never reads like the limit.
                            val size = preview.bytes?.let { ceil(it.toDouble() / 1_048_576 * 10) / 10 }
                            val limit = preferences.maxImageSize
                            note(
                                if (size == null) "Image not shown: over the limit of $limit MB"
                                else "Image not shown: $size MB, limit $limit MB",
                                link.url,
                            )
                            hasImage = true
                        }
                        is LinkPreview.Image -> {
                            val wide = preview.width.toFloat()
                            val high = preview.height.toFloat()
                            // Its pixels are as large as those of a web page.
                            val scale = min(
                                look.density,
                                min(min(width, 300 * look.density) / wide, 250 * look.density / high),
                            )
                            add(Kind.Image(preview.file), link.url, max(1f, wide * scale), max(1f, high * scale))
                            hasImage = true
                        }
                    }
                }
            }
            // Who tapped waits for an answer.
            if (preferences.previewsOnTap && blocks.isEmpty()) {
                note(if (loading) "Loading preview…" else "No preview available", null)
            }
            return Found(blocks, urls)
        }

        private fun Look.lay(
            text: CharSequence, color: Int, width: Float,
            alignment: Layout.Alignment = Layout.Alignment.ALIGN_NORMAL, lines: Int = 1, size: Float = 0.87f,
        ): Layout {
            val paint = TextPaint(Paint.ANTI_ALIAS_FLAG)
            // Not larger with the text of the chat: the room is not either.
            paint.textSize = min(fontSize, 16 * density) * size
            paint.color = color
            return StaticLayout.Builder.obtain(text, 0, text.length, paint, max(1, width.toInt()))
                .setAlignment(alignment)
                .setIncludePad(false)
                .setMaxLines(lines)
                .setEllipsize(TextUtils.TruncateAt.END)
                .build()
        }

        private fun Look.lay(clip: ClipCard, width: Float): Layout {
            val where = listOf(clip.channel, clip.game).filter { it.isNotEmpty() }.joinToString(" · ")
            val about = "${compact(clip.views.toLong())} views · ${clip.creator} · ${clip.date}"
            // Each on a line of its own, cut off where it ends.
            val paint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { textSize = min(fontSize, 16 * density) * CLIP_TEXT }
            val bold = TextPaint(paint).apply { typeface = Typeface.DEFAULT_BOLD }
            fun cut(line: String, paint: TextPaint) =
                TextUtils.ellipsize(line.replace('\n', ' '), paint, max(1f, width), TextUtils.TruncateAt.END)
            val text = SpannableStringBuilder(cut(clip.title, bold))
            text.setSpan(StyleSpan(Typeface.BOLD), 0, text.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            text.setSpan(ForegroundColorSpan(palette.textColor), 0, text.length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            text.append("\n").append(cut(where, paint)).append("\n").append(cut(about, paint))
            return lay(text, palette.mutedColor, width, lines = 3, size = CLIP_TEXT)
        }

        private const val CLIP_TEXT = 0.8f
    }
}

/** The pictures of previews, no larger than they are shown. Only used on the main thread. */
private object PreviewPictures {
    private val cache = object : LruCache<String, Bitmap>(24 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Bitmap) = value.allocationByteCount
    }
    private val loading = mutableSetOf<String>()

    /** Not tried again: these files are there, but cannot be read. */
    private val unreadable = mutableSetOf<String>()
    private val scope = MainScope()

    /** The picture in `file` if it is there. Otherwise it is loaded. `url` is the link it is shown for. */
    fun picture(file: String, url: String?, side: Int): Bitmap? {
        val key = "$side $file"
        cache.get(key)?.let { return it }
        if (key !in unreadable && loading.add(key)) {
            scope.launch {
                val (picture, isThere) = withContext(Dispatchers.Default) {
                    decode(file, side).let { it to (it != null || File(file).exists()) }
                }
                loading.remove(key)
                if (picture != null) {
                    cache.put(key, picture)
                    Pictures.tell()
                } else if (isThere) {
                    unreadable.add(key)
                } else if (url != null) {
                    Previews.forget(url)
                }
            }
        }
        return null
    }

    fun tryAgain() = unreadable.clear()

    /** Of animations only the first picture. */
    private fun decode(file: String, side: Int): Bitmap? = runCatching {
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(File(file))) { decoder, info, _ ->
            val scale = side.toFloat() / max(info.size.width, info.size.height)
            if (scale < 1) {
                decoder.setTargetSize(
                    max(1, (info.size.width * scale).toInt()), max(1, (info.size.height * scale).toInt()),
                )
            }
        }
    }.getOrNull()
}
