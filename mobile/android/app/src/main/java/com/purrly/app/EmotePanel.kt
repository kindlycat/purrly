package com.purrly.app

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.os.SystemClock
import android.text.TextPaint
import android.text.TextUtils
import android.util.TypedValue
import android.view.View
import android.view.ViewGroup
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import uniffi.purrly_ffi.EmoteGroup
import uniffi.purrly_ffi.EmoteTab
import uniffi.purrly_ffi.PanelEmote
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

private val tabs = listOf(
    EmoteTab.RECENT to "Recent", EmoteTab.CHANNEL to "Channel", EmoteTab.MINE to "My", EmoteTab.GLOBAL to "Global", EmoteTab.EFFECTS to "Fx",
    EmoteTab.EMOJI to "Emoji",
)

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
            Row(
                Modifier.padding(horizontal = 12.dp).fillMaxWidth().clip(RoundedCornerShape(10.dp)).background(colors.field)
                    .padding(2.dp).height(IntrinsicSize.Min),
            ) {
                for ((index, name) in tabs.withIndex()) {
                    val chosen = index == tab
                    val look = Modifier.weight(1f).clip(RoundedCornerShape(8.dp))
                        .background(if (chosen) colors.border else colors.field)
                        .clickable(role = Role.Tab) { Screen.emoteTab = index }
                        .semantics { selected = chosen }
                        .padding(vertical = 6.dp)
                    if (name.first == EmoteTab.RECENT) {
                        // As high as the tabs with text.
                        Box(look.fillMaxHeight(), contentAlignment = Alignment.Center) {
                            Icon(painterResource(R.drawable.clock), name.second, Modifier.size(17.dp), tint = colors.text)
                        }
                    } else {
                        Text(
                            name.second,
                            look,
                            fontSize = 13.sp,
                            textAlign = TextAlign.Center,
                            maxLines = 1,
                            fontWeight = if (chosen) FontWeight.SemiBold else FontWeight.Normal,
                        )
                    }
                }
            }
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
    private var groups = emptyList<EmoteGroup>()

    /** The title of a group, or an emote. */
    private var items = emptyList<Any>()
    private var palette = colors
    private val density = resources.displayMetrics.density
    private val grid = GridLayoutManager(context, 8)

    /** Since the last step, in pixels. */
    private var scrolled = 0
    private var last = 0L

    /** Whether emotes go by too fast to load all of them. */
    private var flies = false
    private val pictureLoaded: () -> Unit = { cells().forEach { it.find(loads = !flies) } }

    private val emotes = object : Adapter<ViewHolder>() {
        override fun getItemCount() = items.size
        override fun getItemViewType(at: Int) = if (items[at] is String) 0 else 1

        override fun onCreateViewHolder(parent: ViewGroup, type: Int): ViewHolder {
            val view = if (type == 0) TitleView(context) else EmoteCell(context)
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
        followPictures(pictureLoaded, ::step)
        layoutManager = grid
        adapter = emotes
        itemAnimator = null
        overScrollMode = OVER_SCROLL_IF_CONTENT_SCROLLS
        val side = (8 * density).toInt()
        setPadding(side, 0, side, side / 2)
        clipToPadding = false
        grid.spanSizeLookup = object : GridLayoutManager.SpanSizeLookup() {
            override fun getSpanSize(at: Int) = if (items.getOrNull(at) is String) grid.spanCount else 1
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
        loadStills()
    }

    private fun loadStills() {
        if (isAttachedToWindow) Stills.load(groups.flatMap { group -> group.emotes.mapNotNull { it.image } }, pictureLoaded)
    }

    private fun step(now: Long) {
        val time = SystemClock.uptimeMillis()
        val flew = flies
        // More than three times the height of the panel each second.
        flies = abs(scrolled) / density * 1000 / max(1, time - last) > 800
        scrolled = 0
        last = time
        for (cell in cells()) {
            if (flew && !flies) cell.find(loads = true)
            cell.step(now)
        }
    }

    private fun cells() = (0 until childCount).mapNotNull { getChildAt(it) as? EmoteCell }

    override fun onScrolled(dx: Int, dy: Int) {
        scrolled += dy
    }

    override fun onMeasure(width: Int, height: Int) {
        val room = MeasureSpec.getSize(width) - paddingLeft - paddingRight
        val count = max(1, (room / (46 * density)).toInt())
        if (grid.spanCount != count) grid.spanCount = count
        super.onMeasure(width, height)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        loadStills()
    }

    override fun onDetachedFromWindow() {
        super.onDetachedFromWindow()
        Stills.stop()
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

private class EmoteCell(context: Context) : View(context) {
    var emote: PanelEmote? = null
        private set
    private var picture: Picture? = null
    private var still: Bitmap? = null
    private var missing = false
    private var frame = 0
    private val paint = Paint(Paint.FILTER_BITMAP_FLAG or Paint.ANTI_ALIAS_FLAG)
    private val letters = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { textAlign = Paint.Align.CENTER }

    fun show(new: PanelEmote, color: Int, loads: Boolean) {
        emote = new
        letters.color = color
        contentDescription = new.text
        picture = null
        still = null
        missing = false
        find(loads)
        invalidate()
    }

    /** Shows the first frame until all is there, which is loaded if `loads`. */
    fun find(loads: Boolean) {
        val url = emote?.image ?: return
        if (picture != null) return
        picture = Pictures.picture(url, loads = loads)
        if (picture == null) {
            val found = Stills.still(url)
            val gone = found == null && Pictures.isMissing(url)
            if (found === still && gone == missing) return
            still = found
            missing = gone
        }
        invalidate()
    }

    fun step(now: Long) {
        val picture = picture ?: return
        if (picture.isAnimated && picture.frameAt(now) != frame) invalidate()
    }

    private val room = RectF()

    override fun onDraw(canvas: Canvas) {
        val emote = emote ?: return
        val density = resources.displayMetrics.density
        room.set(3 * density, 6 * density, width - 3 * density, height - 6 * density)
        val picture = picture
        val still = still
        if (picture != null) {
            frame = picture.frameAt(Pictures.now)
            canvas.drawWithin(picture.frame(frame), room, paint)
        } else if (still != null) {
            canvas.drawWithin(still, room, paint)
        } else if (emote.image == null || missing) {
            // An emoji, or the name of what cannot be shown.
            letters.textSize = (if (emote.image == null) 28 else 11) * density
            val needed = letters.measureText(emote.text)
            letters.textSize *= min(1f, max(0.3f, (width - 4 * density) / max(1f, needed)))
            canvas.drawText(emote.text, width / 2f, (height - letters.ascent() - letters.descent()) / 2, letters)
        }
    }
}
