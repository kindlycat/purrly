package com.purrly.app

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.drawable.GradientDrawable
import android.text.Editable
import android.text.InputFilter
import android.text.InputType
import android.text.SpannableString
import android.text.Spanned
import android.text.TextWatcher
import android.text.style.ForegroundColorSpan
import android.text.style.ReplacementSpan
import android.util.TypedValue
import android.view.Gravity
import android.view.KeyEvent
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import androidx.core.graphics.ColorUtils
import androidx.core.text.getSpans
import uniffi.purrly_ffi.EmoteSize
import uniffi.purrly_ffi.WrittenEmote
import uniffi.purrly_ffi.WrittenMention
import kotlin.math.ceil
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * Where messages are written. The names of emotes stay in its text, covered by
 * their pictures. A view of the system: the text fields of Compose cannot draw
 * anything in place of a word.
 */
@SuppressLint("ViewConstructor", "AppCompatCustomView")
class MessageField(context: Context) : EditText(context) {
    /** Called to send the message. */
    var send: () -> Unit = {}
    private var draft: Draft? = null

    /** While the text is changed by the app itself. */
    private var changing = false

    /** Whether to open the keyboard once the window has the focus, such as after a menu. */
    private var typesLater = false
    private val keyboard = context.getSystemService(InputMethodManager::class.java)
    private val density = resources.displayMetrics.density

    init {
        followPictures { now ->
            // Invalidating the view is not enough, as the editor keeps what it
            // has drawn of the text. Setting a span again makes it draw that part anew.
            for (emote in emotes().filter { it.moved(now) }) {
                text.setSpan(emote, text.getSpanStart(emote), text.getSpanEnd(emote), WHOLE)
            }
        }
        background = null
        val (across, up) = (14 * density).roundToInt() to (8 * density).roundToInt()
        setPadding(across, up, across / 2, up)
        gravity = Gravity.CENTER_VERTICAL or Gravity.START
        minHeight = (40 * density).roundToInt()
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 16f)
        maxLines = 5
        includeFontPadding = false
        hint = "Message"
        contentDescription = "Message"
        importantForAutofill = IMPORTANT_FOR_AUTOFILL_NO
        // Several lines, but with a key to send instead of one for a new line. The
        // names of emotes depend on the case, and are no words to correct.
        setRawInputType(InputType.TYPE_CLASS_TEXT)
        imeOptions = EditorInfo.IME_ACTION_SEND or EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI
        setOnEditorActionListener { _, _, _ ->
            send()
            true
        }
        // A message is a single line, however it is shown.
        filters = arrayOf(InputFilter { new, start, end, _, _, _ ->
            val part = new.subSequence(start, end).toString()
            if ('\n' in part) part.trimEnd('\n').replace('\n', ' ') else null
        })
        addTextChangedListener(object : TextWatcher {
            private var shorter = false

            override fun beforeTextChanged(text: CharSequence, start: Int, count: Int, after: Int) {}

            override fun onTextChanged(text: CharSequence, start: Int, before: Int, count: Int) {
                shorter = count < before
            }

            override fun afterTextChanged(text: Editable) {
                if (changing) return
                keepWhole(text, shorter)
                draft?.edited()
            }
        })
    }

    fun show(palette: Palette) {
        setTextColor(palette.textColor)
        setHintTextColor(palette.mutedColor)
        highlightColor = ColorUtils.setAlphaComponent(palette.linkColor, 80)
        textCursorDrawable = GradientDrawable().apply {
            setColor(palette.linkColor)
            setSize((2 * density).roundToInt(), 0)
        }
    }

    /** Goes on with another message. The keyboard stays. */
    fun show(new: Draft?) {
        val old = draft
        if (old === new) return
        if (old != null) {
            old.written = SpannableString(text.toString()).also { copy ->
                for (emote in emotes()) copy.setSpan(emote, text.getSpanStart(emote), text.getSpanEnd(emote), WHOLE)
            }
            old.cursor = selectionEnd
            old.field = null
        }
        draft = new
        changing = true
        setText(new?.written ?: "")
        setSelection(min(new?.cursor ?: 0, text.length))
        changing = false
        new?.field = this
        // The settings may have changed since it was written.
        new?.colorMentions()
        new?.edited()
    }

    fun type() {
        requestFocus()
        typesLater = !hasWindowFocus()
        if (!typesLater) keyboard.showSoftInput(this, 0)
    }

    fun hideKeyboard() {
        typesLater = false
        keyboard.hideSoftInputFromWindow(windowToken, 0)
    }

    override fun onWindowFocusChanged(has: Boolean) {
        super.onWindowFocusChanged(has)
        // Not yet: the keyboard learns of it only after this.
        if (has && typesLater) post { type() }
    }

    fun clear() {
        put(0, text.length, "")
    }

    /** Replaces a part of the text. */
    fun put(start: Int, end: Int, new: String, cursor: Int = start + new.length) {
        // What the keyboard still composes is taken as it is.
        clearComposingText()
        text.replace(start, end, new)
        setSelection(min(cursor, text.length))
        keyboard.restartInput(this)
    }

    /** The text before `end`, back to the last emote. */
    fun wordsBefore(end: Int): String {
        val from = emotes().map { text.getSpanEnd(it) }.filter { it <= end }.maxOrNull() ?: 0
        return text.substring(from, end)
    }

    fun color(mentions: List<WrittenMention>) {
        for (old in text.getSpans<MentionSpan>()) text.removeSpan(old)
        for (mention in mentions) {
            val color = PreferencesModel.values.nameColor(mention.color, colors.fieldColor)
            val start = mention.start.toInt()
            text.setSpan(MentionSpan(color), start, start + mention.length.toInt(), WHOLE)
        }
    }

    /**
     * Covers the emotes in the text by their pictures. Those that may still be
     * written only if `all`, or if they are `awaited`. Returns those whose
     * pictures are not there yet.
     */
    fun show(found: List<WrittenEmote>, all: Boolean, awaited: Set<String>): Set<String> {
        val missing = mutableSetOf<String>()
        val composed = BaseInputConnection.getComposingSpanStart(text)..<BaseInputConnection.getComposingSpanEnd(text)
        for (emote in found) {
            val start = emote.start.toInt()
            val end = start + emote.length.toInt()
            val looks = emote.images.map { it.url to it.effects }
            val old = text.getSpans<EmoteSpan>(start, end)
                .filter { text.getSpanStart(it) < end && text.getSpanEnd(it) > start }
            val standsIn = old.any { it.standsIn }
            if (!standsIn && old.size == 1 && old[0].looks == looks &&
                text.getSpanStart(old[0]) == start && text.getSpanEnd(old[0]) == end
            ) {
                continue
            }
            val written = text.substring(start, end)
            val writing = selectionStart <= end && start <= selectionEnd
            if (!all && !standsIn && written !in awaited && (end == text.length || writing)) continue
            // The keyboard still changes it.
            if (!composed.isEmpty() && composed.first < end && composed.last >= start) continue
            val pictures = emote.images.mapNotNull { Pictures.picture(it.url, it.effects) }
            if (pictures.size < emote.images.size) {
                if (emote.images.none { Pictures.isMissing(it.url, it.effects) }) missing.add(written)
                continue
            }
            old.forEach { text.removeSpan(it) }
            text.setSpan(EmoteSpan(written, looks, pictures, sizes(emote), capHeight()), start, end, WHOLE)
        }
        return missing
    }

    /**
     * Covers a name that was chosen, at once. Until its picture is there, by the
     * first frame of it, as shown where it was chosen.
     */
    fun cover(start: Int, written: String, url: String) {
        val whole = Pictures.picture(url)
        val picture = whole ?: Stills.still(url)?.let { Picture(listOf(it), longArrayOf(0)) } ?: return
        val size = size(0u, picture.width.toFloat() / picture.height)
        val span = EmoteSpan(written, listOf(url to 0u), listOf(picture), listOf(size), capHeight(), standsIn = whole == null)
        text.setSpan(span, start, start + written.length, WHOLE)
    }

    private fun sizes(emote: WrittenEmote) = emote.images.map {
        size(it.effects, if (it.height > 0u) it.width.toFloat() / it.height.toFloat() else 1f)
    }

    private fun size(effects: UInt, ratio: Float): EmoteSize {
        // As high as a line, so that the field does not grow.
        val height = paint.fontMetricsInt.run { descent - ascent }.toFloat()
        return sizeOf(effects, (height * min(ratio, 6f)).roundToInt().toFloat(), height)
    }

    private fun capHeight() = Rect().also { paint.getTextBounds("H", 0, 1, it) }.height().toFloat()

    private fun emotes(): List<EmoteSpan> = text?.getSpans<EmoteSpan>()?.toList().orEmpty()

    /**
     * An emote whose name was changed becomes text again. If that was to delete
     * it, all of its last word is deleted: only the picture was seen.
     */
    private fun keepWhole(text: Editable, shorter: Boolean) {
        var repaired = false
        for (emote in emotes()) {
            val start = text.getSpanStart(emote)
            val end = text.getSpanEnd(emote)
            val now = text.substring(start, end)
            if (now == emote.written) continue
            text.removeSpan(emote)
            if (!shorter || !emote.written.startsWith(now) && !emote.written.endsWith(now)) continue
            changing = true
            text.replace(start, end, emote.withoutLast())
            changing = false
            repaired = true
        }
        // What the keyboard takes to be there is not.
        if (repaired) keyboard.restartInput(this)
    }

    /** The cursor is never amid the name of an emote. */
    override fun onSelectionChanged(start: Int, end: Int) {
        super.onSelectionChanged(start, end)
        // Also called while this is still being made.
        val draft = draft ?: return
        if (changing) return
        var (from, to) = start to end
        for (emote in emotes()) {
            val first = text.getSpanStart(emote)
            val last = text.getSpanEnd(emote)
            val nearest = { at: Int -> if (at - first < last - at) first else last }
            if (from in first + 1..<last) from = if (start == end) nearest(from) else first
            if (to in first + 1..<last) to = if (start == end) nearest(to) else last
        }
        if (from != start || to != end) return setSelection(from, to)
        draft.edited()
    }

    override fun onKeyDown(key: Int, event: KeyEvent): Boolean {
        // Of a connected keyboard, which would start a new line.
        if (key == KeyEvent.KEYCODE_ENTER || key == KeyEvent.KEYCODE_NUMPAD_ENTER) {
            if (event.repeatCount == 0) send()
            return true
        }
        if (key == KeyEvent.KEYCODE_DEL && selectionStart == selectionEnd) {
            val emote = emotes().firstOrNull { text.getSpanEnd(it) == selectionEnd }
            if (emote != null) {
                val start = text.getSpanStart(emote)
                text.removeSpan(emote)
                put(start, selectionEnd, emote.withoutLast())
                draft?.showEmotes(all = true)
                return true
            }
        }
        return super.onKeyDown(key, event)
    }

    override fun onKeyUp(key: Int, event: KeyEvent) =
        key == KeyEvent.KEYCODE_ENTER || key == KeyEvent.KEYCODE_NUMPAD_ENTER || super.onKeyUp(key, event)

    override fun onTextContextMenuItem(id: Int): Boolean {
        val pastes = id == android.R.id.paste || id == android.R.id.pasteAsPlainText
        val done = super.onTextContextMenuItem(if (pastes) android.R.id.pasteAsPlainText else id)
        if (pastes) draft?.showEmotes(all = true)
        return done
    }

    private companion object {
        const val WHOLE = Spanned.SPAN_EXCLUSIVE_EXCLUSIVE
    }
}

private class MentionSpan(color: Int) : ForegroundColorSpan(color)

/**
 * The picture of an emote over its name and the codes of its effects, with those
 * drawn over it.
 */
private class EmoteSpan(
    val written: String,
    /** The address and the effects of each. */
    val looks: List<Pair<String, UInt>>,
    private val pictures: List<Picture>,
    private val sizes: List<EmoteSize>,
    private val capHeight: Float,
    /** Only the first frame, until the pictures are there. */
    val standsIn: Boolean = false,
) : ReplacementSpan() {
    private val width = sizes.maxOf { it.width }
    private val drawn = Paint(Paint.FILTER_BITMAP_FLAG or Paint.ANTI_ALIAS_FLAG)
    private var frames = emptyList<Int>()

    fun withoutLast() = written.split(' ').filter { it.isNotEmpty() }.dropLast(1).joinToString(" ")

    /** Whether there is another frame to show. */
    fun moved(now: Long) = pictures.any { it.isAnimated } && pictures.map { it.frameAt(now) } != frames

    override fun getSize(paint: Paint, text: CharSequence?, start: Int, end: Int, metrics: Paint.FontMetricsInt?): Int {
        // Those of the text, also for a line without any.
        if (metrics != null) paint.getFontMetricsInt(metrics)
        return ceil(width).toInt()
    }

    override fun draw(
        canvas: Canvas, text: CharSequence?, start: Int, end: Int, x: Float,
        top: Int, y: Int, bottom: Int, paint: Paint,
    ) {
        val now = Pictures.now
        frames = pictures.map { it.frameAt(now) }
        val centre = x + width / 2
        val middle = y - capHeight / 2
        for ((index, picture) in pictures.withIndex()) {
            val size = sizes[index]
            // A movement also draws around the emote.
            val across = size.width / 2 + size.marginX
            val up = size.height / 2 + size.marginY
            val room = RectF(centre - across, middle - up, centre + across, middle + up)
            canvas.drawWithin(picture.frame(frames[index]), room, drawn)
        }
    }
}
