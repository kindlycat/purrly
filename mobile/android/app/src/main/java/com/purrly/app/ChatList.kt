package com.purrly.app

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.util.TypedValue
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.InputMethodManager
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import uniffi.purrly_ffi.RowKind
import uniffi.purrly_ffi.isImageLink
import kotlin.math.max

/** The list of messages. Follows the newest one unless the user scrolls up. */
@SuppressLint("ViewConstructor")
class ChatList(context: Context, private val chat: Chat) : RecyclerView(context) {
    private val layout = LinearLayoutManager(context)
    private var look = colors to PreferencesModel.values
    private var scale = 0f

    /** What the rows are to look like here. `null` until it is known how wide they are. */
    private var wanted: Look? = null
    private val density = resources.displayMetrics.density

    private val rowsAdapter = object : Adapter<ViewHolder>() {
        override fun getItemCount() = chat.rows.size

        override fun onCreateViewHolder(parent: ViewGroup, type: Int): ViewHolder {
            val view = RowView(context)
            view.layoutParams = LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT)
            view.setOnClickListener {
                // Closes the keyboard.
                if (!view.tap(chat)) {
                    context.getSystemService(InputMethodManager::class.java).hideSoftInputFromWindow(windowToken, 0)
                    chat.draft.showsEmotes = false
                }
            }
            view.setOnLongClickListener {
                chat.menu = view.row?.row
                true
            }
            return object : ViewHolder(view) {}
        }

        override fun onBindViewHolder(holder: ViewHolder, position: Int) {
            (holder.itemView as RowView).show(laid(position), chat.isOdd(position))
        }

        // It may have been kept for a while, and others came between.
        override fun onViewAttachedToWindow(holder: ViewHolder) {
            val at = holder.bindingAdapterPosition
            if (at != NO_POSITION) (holder.itemView as RowView).setOdd(chat.isOdd(at))
        }
    }

    /**
     * The row, laid out again here if it was for another look. The background gets
     * to all of them later, so the text on the screen would move after the phone
     * is turned.
     */
    private fun laid(position: Int): LaidRow {
        val row = chat.rows[position]
        val wanted = wanted ?: return row
        if (row.look == wanted) return row
        return LaidRow(row.row, wanted).also { chat.rows[position] = it }
    }

    init {
        layoutManager = layout
        adapter = rowsAdapter
        // Messages come and go without moving.
        itemAnimator = null
        overScrollMode = OVER_SCROLL_IF_CONTENT_SCROLLS
        // They can be scrolled out from under the cards.
        clipToPadding = false
        addOnScrollListener(object : OnScrollListener() {
            override fun onScrolled(view: RecyclerView, dx: Int, dy: Int) {
                // Not when the list moves by itself.
                if (scrollState != SCROLL_STATE_IDLE) chat.setFollowing(isAtEnd())
            }

            override fun onScrollStateChanged(view: RecyclerView, state: Int) {
                if (state == SCROLL_STATE_IDLE && isAtEnd()) chat.setFollowing(true)
            }
        })
        setBackgroundColor(colors.backgroundColor)
        followPictures(loaded = { rows().forEach { it.invalidate() } }) { now -> rows().forEach { it.step(now) } }
    }

    /** `scale` is that of the phone's texts. */
    fun show(palette: Palette, preferences: Preferences, scale: Float) {
        if (look == palette to preferences && this.scale == scale) return
        this.scale = scale
        look = palette to preferences
        setBackgroundColor(palette.backgroundColor)
        lay()
    }

    private fun lay() {
        if (width == 0) return
        val (palette, preferences) = look
        val new = lookOf(context, width, preferences, palette)
        wanted = new
        chat.show(new)
    }

    override fun onSizeChanged(width: Int, height: Int, oldWidth: Int, oldHeight: Int) {
        super.onSizeChanged(width, height, oldWidth, oldHeight)
        lay()
        // Those on the screen are shown anew, before they are drawn at this width.
        if (oldWidth != 0 && width != oldWidth) rowsAdapter.notifyDataSetChanged()
        if (chat.scrolledUp) return
        // At once, so that nothing moves with the keyboard, and again when the rows
        // are laid out.
        follow()
        post { if (!chat.scrolledUp) scrollToEnd() }
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        chat.list = this
        rowsAdapter.notifyDataSetChanged()
        scrollToEnd()
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        if (chat.list === this) chat.list = null
    }

    /**
     * Lets the user scroll the first message out from under the cards. No message
     * moves when they come and go.
     */
    fun leaveTopSpace() {
        // Not while the views are laid out.
        post { if (chat.scrolledUp) pad() else scrollToEnd() }
    }

    private fun pad() {
        // Messages that do not fill the list would be moved down by it.
        val top = if (fills()) chat.topSpace else 0
        if (paddingTop != top) setPadding(0, top, 0, 0)
    }

    private fun fills(): Boolean {
        var left = height
        for (at in chat.rows.indices.reversed()) {
            left -= chat.rows[at].height
            if (left < 0) return true
        }
        return false
    }

    fun reload() {
        rowsAdapter.notifyDataSetChanged()
        updated()
    }

    fun inserted(at: Int, count: Int) = rowsAdapter.notifyItemRangeInserted(at, count)

    fun removed(at: Int, count: Int) = rowsAdapter.notifyItemRangeRemoved(at, count)

    // Without a payload, the list would cross-fade to another view.
    fun changed(at: Int) = rowsAdapter.notifyItemChanged(at, Unit)

    /** After the changes of an update. */
    fun updated() {
        // Rows between others make those below them odd or even.
        for (view in rows()) {
            val at = getChildAdapterPosition(view)
            if (at != NO_POSITION) view.setOdd(chat.isOdd(at))
        }
        // Not while the user scrolls: that would end the gesture.
        if (!chat.scrolledUp && scrollState == SCROLL_STATE_IDLE) follow()
    }

    fun scrollToEnd() {
        stopScroll()
        follow()
    }

    private fun follow() {
        chat.setFollowing(true)
        pad()
        if (chat.rows.isNotEmpty()) layout.scrollToPosition(chat.rows.size - 1)
    }

    private fun isAtEnd(): Boolean {
        val last = layout.findViewByPosition(chat.rows.size - 1) ?: return chat.rows.isEmpty()
        return last.bottom - height <= 40 * density
    }

    private fun rows() = (0 until childCount).map { getChildAt(it) as RowView }
}

/** The look of rows that are so wide. Follows the text size of the phone, too. */
fun lookOf(context: Context, width: Int, preferences: Preferences, palette: Palette): Look {
    val metrics = context.resources.displayMetrics
    val fontSize = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, preferences.fontSize.toFloat(), metrics)
    return Look(width, preferences, palette, metrics.density, fontSize)
}

/** Draws a row. */
open class RowView(context: Context) : View(context) {
    var row: LaidRow? = null
        private set

    /** Where the last touch began. */
    var touched = 0f to 0f
        private set

    private var odd = false
    private var frames = IntArray(0)

    /** Those of the row that are there. Kept here, so that none on the screen is decoded again. */
    private var pictures = emptyArray<Picture?>()
    private val paint = Paint(Paint.FILTER_BITMAP_FLAG or Paint.ANTI_ALIAS_FLAG)

    fun show(new: LaidRow, odd: Boolean) {
        val resized = row?.height != new.height
        take(new, odd)
        if (resized) requestLayout()
    }

    /** `background` is for a row that is not in the list. */
    protected fun take(new: LaidRow, odd: Boolean, background: Int? = null) {
        row = new
        this.odd = odd
        frames = IntArray(new.pictures.size)
        // Before the old ones are let go: often they are the same.
        pictures = Array(new.pictures.size) { find(new.pictures[it]) }
        setBackgroundColor(background ?: new.look.background(new.row, odd))
        alpha = if (new.row.deleted) 0.4f else 1f
        val event = (new.row.kind as? RowKind.Event)?.text.orEmpty()
        contentDescription = listOf(event, new.row.name, new.row.text).filter { it.isNotEmpty() }.joinToString(": ")
        for (link in new.links) Previews.load(link, new.look.preferences.maxImageSize)
        invalidate()
    }

    fun setOdd(odd: Boolean) {
        val row = row ?: return
        if (odd == this.odd || !row.look.preferences.alternates) return
        this.odd = odd
        setBackgroundColor(row.look.background(row.row, odd))
    }

    /** Redraws if an animated emote has moved on. */
    fun step(now: Long) {
        val row = row ?: return
        for (index in row.pictures.indices) {
            val picture = picture(row, index) ?: continue
            if (picture.isAnimated && picture.frameAt(now) != frames[index]) return invalidate()
        }
    }

    private fun find(placed: LaidRow.Placed) = Pictures.startOrPicture(placed.url, placed.effects)

    private fun picture(row: LaidRow, index: Int): Picture? {
        val shown = pictures[index]
        if (shown?.isWhole == true) return shown
        // A start that is gone from its cache again stays on the screen.
        return find(row.pictures[index])?.also { pictures[index] = it } ?: shown
    }

    override fun onMeasure(width: Int, height: Int) {
        setMeasuredDimension(MeasureSpec.getSize(width), row?.height ?: 0)
    }

    override fun onDraw(canvas: Canvas) {
        val row = row ?: return
        row.draw(canvas)
        val now = Pictures.now
        for ((index, placed) in row.pictures.withIndex()) {
            val picture = picture(row, index) ?: continue
            frames[index] = picture.frameAt(now)
            canvas.drawWithin(picture.frame(frames[index]), placed.room, paint)
        }
        for (block in row.blocks) block.draw(canvas, paint)
        if (row.look.preferences.lines) {
            paint.color = row.look.palette.separatorColor
            val thin = max(1f, row.look.density / 3)
            canvas.drawRect(0f, height - thin, width.toFloat(), height.toFloat(), paint)
        }
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_DOWN) touched = event.x to event.y
        return super.onTouchEvent(event)
    }
}

/**
 * What a tap on a message does, in the chat and in a thread. `false` if nothing
 * was there. `leave` is called before what leads back to the chat.
 */
fun RowView.tap(chat: Chat, leave: () -> Unit = {}): Boolean {
    val row = row ?: return false
    val (x, y) = touched
    val slack = 4 * row.look.density
    val block = row.blocks.firstOrNull {
        x >= it.frame.left && x <= it.frame.right && y >= it.frame.top - slack && y <= it.frame.bottom + slack
    }
    val kind = block?.kind
    if (kind is PreviewBlock.Kind.Button) {
        Previews.ask(kind.links)
        return true
    }
    val url = block?.url ?: row.linkAt(x, y)
    if (url != null) {
        when {
            kind is PreviewBlock.Kind.Image -> ImageViewer.show(url, kind.file)
            block == null && isImageLink(url) -> ImageViewer.show(url)
            else -> openLink(context, url)
        }
        return true
    }
    if (!AccountModel.signedIn || block != null) return false
    val name = row.nameAt(x, y) ?: return false
    leave()
    chat.draft.mention(name)
    return true
}
