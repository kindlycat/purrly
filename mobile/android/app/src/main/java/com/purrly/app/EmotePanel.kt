package com.purrly.app

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.ImageDecoder
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.drawable.AnimatedImageDrawable
import android.graphics.drawable.Drawable
import android.os.SystemClock
import android.text.TextPaint
import android.text.TextUtils
import android.util.LruCache
import android.util.TypedValue
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.MeasurePolicy
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import kotlinx.coroutines.withContext
import uniffi.purrly_ffi.EmoteGroup
import uniffi.purrly_ffi.EmoteTab
import uniffi.purrly_ffi.PanelEmote
import uniffi.purrly_ffi.PanelImage
import java.io.File
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

private val tabs = listOf(
    EmoteTab.RECENT to "Recent", EmoteTab.CHANNEL to "Channel", EmoteTab.MINE to "My", EmoteTab.GLOBAL to "Global", EmoteTab.EFFECTS to "Fx",
    EmoteTab.EMOJI to "Emoji",
)

/** Each tab as wide as what is in it, plus an even share of the room left. */
private val byContent = MeasurePolicy { parts, constraints ->
    val wanted = parts.map { it.maxIntrinsicWidth(Constraints.Infinity) }
    val extra = (constraints.maxWidth - wanted.sum()) / parts.size
    val widths = wanted.map { (it + extra).coerceAtLeast(0) }.toMutableList()
    // The pixels lost in the division go to the last one.
    widths[widths.lastIndex] = (constraints.maxWidth - widths.dropLast(1).sum()).coerceAtLeast(0)
    val height = parts.indices.maxOf { parts[it].maxIntrinsicHeight(widths[it]) }
    val placed = parts.mapIndexed { index, part -> part.measure(Constraints.fixed(widths[index], height)) }
    layout(constraints.maxWidth, height) {
        var x = 0
        for (part in placed) {
            part.placeRelative(x, 0)
            x += part.width
        }
    }
}

/** The emotes to choose from, in place of the keyboard. */
@Composable
fun EmotePanel(draft: Draft, modifier: Modifier = Modifier) {
    // `null` until they are read.
    var groups by remember(draft) { mutableStateOf<List<EmoteGroup>?>(null) }
    var search by remember(draft) { mutableStateOf("") }
    var named by remember(draft) { mutableStateOf<PanelEmote?>(null) }
    LaunchedEffect(draft, draft.sentCount) { groups = draft.emotes() }
    DisposableEffect(draft) { onDispose { draft.searchesEmotes = false } }

    val word = search.trim().lowercase()
    val tab = Screen.emoteTab.coerceIn(tabs.indices)
    // Those of the tab, or all that are searched for.
    val shown = remember(groups, word, tab) {
        if (word.isEmpty()) {
            groups.orEmpty().filter { it.tab == tabs[tab].first }
        } else {
            // The recent ones are all in another tab too.
            groups.orEmpty().filter { it.tab != EmoteTab.RECENT }
                .map { group -> group.copy(emotes = group.emotes.filter { word in it.search }) }
                .filter { it.emotes.isNotEmpty() }
        }
    }
    Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        SearchField(search, { search = it }, { draft.searchesEmotes = it })
        if (search.isEmpty() && !draft.searchesEmotes) {
            Layout(
                modifier = Modifier.padding(horizontal = 12.dp).fillMaxWidth().clip(RoundedCornerShape(10.dp))
                    .background(colors.field).padding(2.dp),
                measurePolicy = byContent,
                content = {
                    for ((index, name) in tabs.withIndex()) {
                        val chosen = index == tab
                        Box(
                            Modifier.clip(RoundedCornerShape(8.dp))
                                .background(if (chosen) colors.border else colors.field)
                                .clickable(role = Role.Tab) { Screen.emoteTab = index }
                                .semantics { selected = chosen }
                                .padding(vertical = 6.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            if (name.first == EmoteTab.RECENT) {
                                Icon(painterResource(R.drawable.clock), name.second, Modifier.size(17.dp), tint = colors.text)
                            } else {
                                // Takes the room of the bold name, so that no tab moves when it is chosen.
                                Text(
                                    name.second,
                                    Modifier.alpha(0f).clearAndSetSemantics {},
                                    fontSize = 13.sp,
                                    maxLines = 1,
                                    fontWeight = FontWeight.SemiBold,
                                )
                                Text(
                                    name.second,
                                    fontSize = 13.sp,
                                    maxLines = 1,
                                    fontWeight = if (chosen) FontWeight.SemiBold else FontWeight.Normal,
                                )
                            }
                        }
                    }
                },
            )
        }
        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
            val palette = colors
            AndroidView(
                // Views would draw beyond their bounds.
                modifier = Modifier.fillMaxSize().clipToBounds(),
                factory = { EmoteGrid(it) },
                update = {
                    it.pick = draft::insert
                    it.tellName = { emote -> named = emote }
                    it.swipe = { step ->
                        // Not while the tabs are hidden.
                        if (search.isEmpty() && !draft.searchesEmotes) {
                            Screen.emoteTab = (tab + step).coerceIn(tabs.indices)
                        }
                    }
                    it.show(shown, palette)
                },
            )
            if (groups == null) {
                CircularProgressIndicator()
            } else if (shown.isEmpty()) {
                val empty = when {
                    search.isNotEmpty() -> "Nothing found"
                    tabs[tab].first == EmoteTab.RECENT -> "Emotes you send here show up in this tab."
                    else -> "No emotes here"
                }
                Text(empty, color = colors.muted, textAlign = TextAlign.Center)
            }
        }
    }
    named?.let { emote ->
        val context = LocalContext.current
        Question(emote.text, confirm = "Copy", cancel = "Close", dismiss = { named = null }) { copy(context, emote.text) }
    }
}

@Composable
private fun SearchField(text: String, change: (String) -> Unit, focused: (Boolean) -> Unit) {
    val keyboard = LocalSoftwareKeyboardController.current
    Row(
        Modifier.padding(horizontal = 12.dp).fillMaxWidth().height(36.dp).clip(RoundedCornerShape(10.dp))
            .background(colors.field),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BasicTextField(
            value = text,
            onValueChange = change,
            modifier = Modifier.weight(1f).padding(horizontal = 12.dp).onFocusChanged { focused(it.isFocused) },
            singleLine = true,
            textStyle = TextStyle(color = colors.text, fontSize = 15.sp),
            cursorBrush = SolidColor(colors.link),
            keyboardOptions = KeyboardOptions(
                capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false, imeAction = ImeAction.Done,
            ),
            keyboardActions = KeyboardActions(onDone = { keyboard?.hide() }),
            decorationBox = { field ->
                if (text.isEmpty()) Text("Search emotes", color = colors.muted, fontSize = 15.sp)
                field()
            },
        )
        if (text.isNotEmpty()) {
            Box(Modifier.size(40.dp, 36.dp).clickable { change("") }, contentAlignment = Alignment.Center) {
                Icon(painterResource(R.drawable.close), "Clear the search", Modifier.size(18.dp), tint = colors.muted)
            }
        }
    }
}

/** There may be thousands, so only those in view exist. */
@SuppressLint("ViewConstructor", "NotifyDataSetChanged")
private class EmoteGrid(context: Context) : RecyclerView(context) {
    var pick: (PanelEmote) -> Unit = {}

    /** Told the emote that was pressed for long. */
    var tellName: (PanelEmote) -> Unit = {}

    /** Told of a swipe to the next tab with 1, or to the one before with -1. */
    var swipe: (Int) -> Unit = {}
    private var groups = emptyList<EmoteGroup>()

    /** The title of a group, or an emote. */
    private var items = emptyList<Any>()
    private var palette = colors
    private val density = resources.displayMetrics.density
    private val grid = GridLayoutManager(context, 8)

    /** Since the last step, in pixels. */
    private var scrolled = 0
    private var last = 0L

    /** In how many of the next steps to tell what is in view: it changes a bit later. */
    private var settling = 0

    /** Images that could not be loaded, not asked for again while the panel is open. */
    private val missing = mutableSetOf<String>()

    /** Whether emotes go by too fast to load all of them. */
    private var flies = false
    private val pictureLoaded: () -> Unit = { cells().forEach { it.find(loads = !flies) } }

    private val emotes = object : Adapter<ViewHolder>() {
        override fun getItemCount() = items.size
        override fun getItemViewType(at: Int) = if (items[at] is String) 0 else 1

        override fun onCreateViewHolder(parent: ViewGroup, type: Int): ViewHolder {
            val view = if (type == 0) TitleView(context) else EmoteCell(context, missing) { pictureLoaded() }
            val height = (if (type == 0) 28 else 44) * density
            view.layoutParams = GridLayoutManager.LayoutParams(LayoutParams.MATCH_PARENT, height.toInt())
            if (view is EmoteCell) {
                view.setOnClickListener { view.emote?.let { pick(it) } }
                view.setOnLongClickListener {
                    view.emote?.let { tellName(it) }
                    true
                }
            }
            return object : ViewHolder(view) {}
        }

        override fun onBindViewHolder(holder: ViewHolder, at: Int) {
            when (val view = holder.itemView) {
                is TitleView -> view.show(items[at] as String, palette.mutedColor)
                is EmoteCell -> view.show(items[at] as PanelEmote, palette.textColor, loads = !flies)
            }
        }

        // Cells are kept for a while, and miss what arrives meanwhile.
        override fun onViewAttachedToWindow(holder: ViewHolder) {
            (holder.itemView as? EmoteCell)?.find(loads = !flies)
        }
    }

    init {
        followPictures(pictureLoaded) { step() }
        addOnItemTouchListener(Swipes())
        layoutManager = grid
        adapter = emotes
        itemAnimator = null
        overScrollMode = OVER_SCROLL_IF_CONTENT_SCROLLS
        val side = (8 * density).toInt()
        setPadding(side, 0, side, side / 2)
        clipToPadding = false
        grid.spanSizeLookup = object : GridLayoutManager.SpanSizeLookup() {
            override fun getSpanSize(at: Int) = if (items.getOrNull(at) is String) grid.spanCount else 1
        }.apply {
            // Without these, the place of an item is counted from the first one.
            isSpanIndexCacheEnabled = true
            isSpanGroupIndexCacheEnabled = true
        }
    }

    /** Takes the touches that go sideways, so that they pick no emote. */
    private inner class Swipes : SimpleOnItemTouchListener() {
        private val slop = ViewConfiguration.get(context).scaledTouchSlop
        private var x = 0f
        private var y = 0f
        private var scrolls = false

        override fun onInterceptTouchEvent(list: RecyclerView, event: MotionEvent): Boolean {
            if (event.actionMasked == MotionEvent.ACTION_DOWN) {
                x = event.x
                y = event.y
                scrolls = false
            }
            if (event.actionMasked != MotionEvent.ACTION_MOVE || scrolls) return false
            val across = abs(event.x - x)
            val down = abs(event.y - y)
            if (across > slop && across > 2 * down) return true
            scrolls = down > slop
            return false
        }

        override fun onTouchEvent(list: RecyclerView, event: MotionEvent) {
            val across = event.x - x
            if (event.actionMasked == MotionEvent.ACTION_UP && abs(across) > 48 * density) {
                swipe(if (across < 0) 1 else -1)
            }
        }
    }

    fun show(new: List<EmoteGroup>, palette: Palette) {
        if (new == groups && palette === this.palette) return
        val moved = new != groups
        groups = new
        this.palette = palette
        // The recent emotes have no title.
        items = new.flatMap { listOfNotNull<Any>(it.title.ifEmpty { null }) + it.emotes }
        emotes.notifyDataSetChanged()
        if (moved) grid.scrollToPosition(0)
        settling = 3
        loadStills()
    }

    private fun loadStills() {
        if (isAttachedToWindow) Stills.load(groups.flatMap { group -> group.emotes.mapNotNull { it.image } }, pictureLoaded)
    }

    private fun step() {
        val time = SystemClock.uptimeMillis()
        val flew = flies
        // More than three times the height of the panel each second.
        flies = abs(scrolled) / density * 1000 / max(1, time - last) > 800
        if (scrolled != 0) settling = 3
        scrolled = 0
        last = time
        if (settling > 0) {
            settling--
            val urls = cells().mapNotNull { it.emote?.image }
            client.panelShows(urls)
            Stills.shows(urls)
        }
        if (flew && !flies) cells().forEach { it.find(loads = true) }
    }

    private fun cells() = (0 until childCount).mapNotNull { getChildAt(it) as? EmoteCell }

    override fun onScrolled(dx: Int, dy: Int) {
        scrolled += dy
    }

    override fun onMeasure(width: Int, height: Int) {
        val room = MeasureSpec.getSize(width) - paddingLeft - paddingRight
        val count = max(1, (room / (46 * density)).toInt())
        if (grid.spanCount != count) grid.spanCount = count
        // A few rows of emotes are kept for reuse.
        recycledViewPool.setMaxRecycledViews(1, 3 * count)
        super.onMeasure(width, height)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        settling = 3
        loadStills()
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        client.panelShows(emptyList())
        Stills.stop()
        SpareImages.clear()
    }
}

private class TitleView(context: Context) : View(context) {
    private var title = ""
    private val paint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
        textSize = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, 12f, resources.displayMetrics)
    }

    fun show(title: String, color: Int) {
        this.title = title
        paint.color = color
        contentDescription = title
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        val left = 4 * resources.displayMetrics.density
        val line = TextUtils.ellipsize(title, paint, width - 2 * left, TextUtils.TruncateAt.END).toString()
        canvas.drawText(line, left, (height - paint.ascent() - paint.descent()) / 2, paint)
    }
}

/**
 * Images that were scrolled out of view, to be there at once when they come back.
 * Each is only in one cell at a time. Only used on the main thread.
 */
private object SpareImages {
    private val images = LruCache<String, Drawable>(150)

    fun keep(url: String, image: Drawable) {
        images.put(url, image)
    }

    fun take(url: String): Drawable? = images.remove(url)

    fun clear() = images.evictAll()
}

/** What was read of a file; without an image if that is not possible. */
private class ReadImage(val image: Drawable?)

/**
 * Its image moves by itself: the system decodes each frame when it is shown, so
 * that it starts at once. Copies of an emote do not move in step, as in the chat.
 */
@SuppressLint("ViewConstructor")
private class EmoteCell(
    context: Context,
    private val missing: MutableSet<String>,
    /** Has the cells ask again for what they lack. */
    private val askAgain: () -> Unit,
) : View(context) {
    var emote: PanelEmote? = null
        private set
    private var image: Drawable? = null
    private var still: Bitmap? = null

    /** What is being loaded for this cell. */
    private var loading: String? = null

    private val paint = Paint(Paint.FILTER_BITMAP_FLAG or Paint.ANTI_ALIAS_FLAG)
    private val letters = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { textAlign = Paint.Align.CENTER }

    fun show(new: PanelEmote, color: Int, loads: Boolean) {
        letters.color = color
        contentDescription = new.text
        if (new.image != emote?.image) {
            drop()
            still = null
        }
        emote = new
        find(loads)
        invalidate()
    }

    private fun drop() {
        val old = image ?: return
        (old as? AnimatedImageDrawable)?.stop()
        old.callback = null
        image = null
        emote?.image?.let { SpareImages.keep(it, old) }
    }

    private fun use(new: Drawable) {
        image = new
        new.callback = this
        move()
        invalidate()
    }

    private fun shows(url: String) = emote?.image == url && isAttachedToWindow

    /** Shows the first frame until the image is there, which is loaded if `loads`. */
    fun find(loads: Boolean) {
        val url = emote?.image ?: return
        if (image != null) return
        SpareImages.take(url)?.let { return use(it) }
        val found = Stills.still(url)
        if (found !== still) {
            still = found
            invalidate()
        }
        if (loads && loading != url && url !in missing) load(url)
    }

    private fun load(url: String) {
        loading = url
        scope.launch {
            val got = client.panelImage(url)
            val read = (got as? PanelImage.File)?.let { file ->
                Stills.arrived(url, file.path)
                decoding.withPermit {
                    // It may have been scrolled out of view meanwhile.
                    if (shows(url)) ReadImage(withContext(Dispatchers.Default) { decode(file.path) }) else null
                }
            }
            if (got == PanelImage.Missing || (read != null && read.image == null)) missing.add(url)
            if (loading == url) loading = null
            val found = read?.image
            when {
                !shows(url) -> if (found != null) SpareImages.keep(url, found)
                image != null -> {}
                found != null -> use(found)
                url in missing -> invalidate()
                // Back in view since it was given up.
                else -> askAgain()
            }
        }
    }

    private fun decode(file: String): Drawable? = runCatching {
        ImageDecoder.decodeDrawable(ImageDecoder.createSource(File(file))) { decoder, info, _ ->
            val scale = Pictures.height.toFloat() / info.size.height
            if (scale < 1) decoder.setTargetSize(max(1, (info.size.width * scale).toInt()), Pictures.height)
        }
    }.getOrNull()

    private fun move() {
        val animation = image as? AnimatedImageDrawable ?: return
        animation.repeatCount = AnimatedImageDrawable.REPEAT_INFINITE
        // The time stands still when nothing should move.
        if (Pictures.now != 0L) animation.start()
    }

    // The system calls back only for what a view says is its own.
    override fun verifyDrawable(who: Drawable) = who === image || super.verifyDrawable(who)

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        move()
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        (image as? AnimatedImageDrawable)?.stop()
    }

    private val room = RectF()

    override fun onDraw(canvas: Canvas) {
        val emote = emote ?: return
        val density = resources.displayMetrics.density
        room.set(3 * density, 6 * density, width - 3 * density, height - 6 * density)
        val image = image
        val still = still
        if (image != null) {
            val scale = min(room.width() / image.intrinsicWidth, room.height() / image.intrinsicHeight)
            val halfWidth = image.intrinsicWidth * scale / 2
            val halfHeight = image.intrinsicHeight * scale / 2
            image.setBounds(
                (room.centerX() - halfWidth).toInt(), (room.centerY() - halfHeight).toInt(),
                (room.centerX() + halfWidth).toInt(), (room.centerY() + halfHeight).toInt(),
            )
            image.draw(canvas)
        } else if (still != null) {
            canvas.drawWithin(still, room, paint)
        } else if (emote.image == null || emote.image in missing) {
            // An emoji, or the name of what cannot be shown.
            letters.textSize = (if (emote.image == null) 28 else 11) * density
            val needed = letters.measureText(emote.text)
            letters.textSize *= min(1f, max(0.3f, (width - 4 * density) / max(1f, needed)))
            canvas.drawText(emote.text, width / 2f, (height - letters.ascent() - letters.descent()) / 2, letters)
        }
    }

    private companion object {
        val scope = MainScope()

        /** For a few to be decoded at a time. */
        val decoding = Semaphore(3)
    }
}
