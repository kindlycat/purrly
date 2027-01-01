package com.purrly.app

import android.content.Context
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListItemInfo
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.changedToUp
import androidx.compose.ui.input.pointer.changedToUpIgnoreConsumed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.PopupProperties
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.purrly_ffi.channelLogin
import uniffi.purrly_ffi.liveOrder
import uniffi.purrly_ffi.FollowsException
import uniffi.purrly_ffi.OpenException

/** The open channels, remembered for the next start. */
object Tabs {
    private val saved = appContext.getSharedPreferences("tabs", Context.MODE_PRIVATE)
    val chats = mutableStateListOf<Chat>()

    /** The names of those that are live, which is only known to an account. */
    var live by mutableStateOf(emptySet<String>())
        private set

    var selected by mutableStateOf<String?>(null)
        private set

    /** The tab that slides into view after a swipe, until it is selected. */
    var coming by mutableStateOf<String?>(null)

    /** The one to mark in the bar. */
    val marked get() = coming ?: selected
    val current get() = chats.firstOrNull { it.id == selected }

    init {
        for (name in saved.getString("channels", "").orEmpty().split('\n').filter { it.isNotEmpty() }) {
            try {
                chats.add(Chat(name))
            } catch (_: OpenException) {
            }
        }
        val last = saved.getString("selected", null)
        selected = (chats.firstOrNull { it.id == last } ?: chats.firstOrNull())?.id
    }

    fun select(id: String?) {
        // What came in the one that was left has been seen too.
        for (chat in chats) if (chat.id == selected || chat.id == id) chat.mentioned = false
        if (id != selected) current?.draft?.closeEmotes()
        selected = id
        saved.edit().putString("selected", id).apply()
    }

    /** What came in the one on the screen while the app was not has been seen now. */
    fun cameBack() {
        current?.mentioned = false
    }

    /**
     * Opens a channel by its name or a link to it, or shows it if it is open.
     * Returns its name.
     */
    @Throws(OpenException::class)
    fun open(name: String): String {
        val login = channelLogin(name)
        // A second chat would connect only to be closed at once.
        val chat = chats.firstOrNull { it.id == login } ?: Chat(name).also {
            chats.add(it)
            save()
        }
        select(chat.id)
        return chat.id
    }

    fun close(chat: Chat) {
        val index = chats.indexOf(chat)
        if (index < 0) return
        if (selected == chat.id) select((chats.getOrNull(index + 1) ?: chats.getOrNull(index - 1))?.id)
        chats.removeAt(index)
        // It is not to start when the channel is opened again.
        if (Watching.channel == chat.id) Watching.close()
        chat.close()
        save()
    }

    /**
     * Moves the tab `id` to the place of `other`. While live channels are kept
     * first, only among those that are live, or among the others.
     */
    fun move(id: String, other: String) {
        val from = chats.indexOfFirst { it.id == id }
        val to = chats.indexOfFirst { it.id == other }
        if (from < 0 || to < 0 || from == to) return
        if (PreferencesModel.values.liveFirst && (id in live) != (other in live)) return
        arrange(chats.toMutableList().apply { add(to, removeAt(from)) })
    }

    /**
     * Keeps track of who is live until it is cancelled. If `sorts`, live channels
     * come first: the others keep their order, and one that changes moves to the
     * end of the live ones.
     */
    suspend fun followLive(sorts: Boolean) {
        while (true) {
            val names = chats.map { it.id }
            // What is known stays when it cannot be loaded.
            val now = try {
                if (names.isEmpty()) null else client.liveAmong(names).toSet()
            } catch (_: FollowsException) {
                null
            }
            if (now != null) {
                val before = live
                live = now
                for (chat in chats) if (chat.id in names) chat.setLive(chat.id in now)
                if (sorts) {
                    val order = liveOrder(chats.map { it.id }, before.toList(), now.toList())
                    arrange(order.mapNotNull { name -> chats.firstOrNull { it.id == name } })
                }
                Watching.checked(now, chats.map { it.id }.filter { it in now && it !in before }, selected)
            }
            delay(15_000)
        }
    }

    private fun arrange(new: List<Chat>) {
        if (new.map { it.id } == chats.map { it.id }) return
        // At once: nothing is to see a list that lacks one or has it twice.
        Snapshot.withMutableSnapshot {
            chats.clear()
            chats.addAll(new)
        }
        save()
    }

    fun forgetLive() {
        live = emptySet()
    }

    private fun save() {
        saved.edit().putString("channels", chats.joinToString("\n") { it.id }).apply()
    }
}

/** The tabs, with a button to watch the stream of the one that is shown. */
@Composable
fun TabBar() {
    val scroller = rememberLazyListState()
    LaunchedEffect(Tabs.marked, Tabs.chats.size) { scroller.reveal(Tabs.chats.indexOfFirst { it.id == Tabs.marked }) }
    Row(Modifier.fillMaxWidth().height(44.dp), verticalAlignment = Alignment.CenterVertically) {
        Tabs.current?.takeIf { Screen.showsPlayer }?.let { chat ->
            // While another channel plays, this changes to the one shown.
            val watching = Watching.channel == chat.id
            IconButton(onClick = { if (watching) Watching.hide() else Watching.show(chat.id) }) {
                Icon(
                    painterResource(if (watching) R.drawable.watching else R.drawable.watch),
                    if (watching) "Show only the chat" else "Watch the stream",
                )
            }
        }
        // The tab whose menu is open, and the one under a long press, to be moved.
        var menu by remember { mutableStateOf<String?>(null) }
        var held by remember { mutableStateOf<String?>(null) }
        val scope = rememberCoroutineScope()
        val feedback = LocalHapticFeedback.current
        LazyRow(
            Modifier.weight(1f).padding(end = 4.dp).pointerInput(scroller) {
                awaitEachGesture {
                    val down = awaitFirstDown(requireUnconsumed = false)
                    val id = scroller.tabAt(down.position.x)?.key as? String ?: return@awaitEachGesture
                    // Lifted, or moved to scroll. `null` if it is held.
                    val lifted = withTimeoutOrNull(viewConfiguration.longPressTimeoutMillis) {
                        while (true) {
                            val change = awaitPointerEvent().changes.firstOrNull { it.id == down.id }
                            if (change == null || change.isConsumed) return@withTimeoutOrNull false
                            if (change.changedToUp()) return@withTimeoutOrNull true
                            val way = (change.position - down.position).getDistance()
                            if (way > viewConfiguration.touchSlop) return@withTimeoutOrNull false
                        }
                        @Suppress("UNREACHABLE_CODE") false
                    }
                    if (lifted == true) Tabs.select(id)
                    if (lifted != null) return@awaitEachGesture
                    feedback.performHapticFeedback(HapticFeedbackType.LongPress)
                    held = id
                    menu = id
                    var moved = false
                    while (true) {
                        // Before the list gets it, which would scroll.
                        val change = awaitPointerEvent(PointerEventPass.Initial).changes.firstOrNull { it.id == down.id } ?: break
                        change.consume()
                        if (change.changedToUpIgnoreConsumed()) break
                        if ((change.position - down.position).getDistance() > viewConfiguration.touchSlop) moved = true
                        if (!moved) continue
                        menu = null
                        val next = scroller.moveTo(id, change.position.x) ?: continue
                        // Brings the next one into view, to be able to drag further.
                        scope.launch { scroller.reveal(next) }
                    }
                    held = null
                }
            },
            state = scroller,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            items(Tabs.chats, key = { it.id }) { chat ->
                Tab(chat, chat.id == held, chat.id == menu, Modifier.animateItem()) { menu = null }
            }
        }
    }
}

private fun LazyListState.tabAt(x: Float): LazyListItemInfo? =
    layoutInfo.visibleItemsInfo.firstOrNull { x >= it.offset && x < it.offset + it.size }

/** Scrolls to a tab unless all of it is in view. */
private suspend fun LazyListState.reveal(index: Int) {
    if (index !in Tabs.chats.indices) return
    val end = layoutInfo.viewportEndOffset
    val shown = layoutInfo.visibleItemsInfo.firstOrNull { it.index == index }
    when {
        shown == null -> animateScrollToItem(index)
        shown.offset < 0 -> animateScrollBy(shown.offset.toFloat())
        shown.offset + shown.size > end -> animateScrollBy((shown.offset + shown.size - end).toFloat())
    }
}

/**
 * Moves the tab `id` to the place below the finger. Returns the index of the one
 * after it if it was moved.
 */
private fun LazyListState.moveTo(id: String, x: Float): Int? {
    val dragged = layoutInfo.visibleItemsInfo.firstOrNull { it.key == id } ?: return null
    val other = tabAt(x) ?: return null
    // Only once it would be below the finger then: tabs have different widths.
    val right = other.index > dragged.index && x >= other.offset + other.size - dragged.size
    val left = other.index < dragged.index && x <= other.offset + dragged.size
    val before = Tabs.chats.indexOfFirst { it.id == id }
    if (!right && !left || before != dragged.index) return null
    Tabs.move(id, other.key as String)
    val now = Tabs.chats.indexOfFirst { it.id == id }
    if (now == before) return null
    // Otherwise the list would follow the first tab to its new place.
    requestScrollToItem(firstVisibleItemIndex, firstVisibleItemScrollOffset)
    return (if (now > before) now + 1 else now - 1).coerceIn(Tabs.chats.indices)
}

@Composable
private fun Tab(chat: Chat, held: Boolean, menu: Boolean, modifier: Modifier, closeMenu: () -> Unit) {
    val marked = chat.id == Tabs.marked
    val mentioned = chat.mentioned && !marked
    // It grows while it can be moved.
    val scale by animateFloatAsState(if (held) 1.1f else 1f)
    Box(modifier.height(44.dp), contentAlignment = Alignment.Center) {
        Row(
            Modifier.height(34.dp)
                .graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                }
                .clip(CircleShape)
                .background(if (held) colors.secondary else if (marked) colors.border else colors.background)
                .semantics(mergeDescendants = true) {
                    role = Role.Tab
                    selected = marked
                    if (mentioned) stateDescription = "You were mentioned"
                    // The touches are handled by the bar.
                    onClick {
                        Tabs.select(chat.id)
                        true
                    }
                    customActions = listOf(CustomAccessibilityAction("Close") {
                        Tabs.close(chat)
                        true
                    })
                }
                .padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                chat.id,
                fontSize = 14.sp,
                fontWeight = if (marked) FontWeight.SemiBold else FontWeight.Normal,
                color = if (mentioned) colors.red else if (marked) colors.text else colors.muted,
            )
            if (chat.id in Tabs.live) {
                Box(Modifier.size(6.dp).clip(CircleShape).background(colors.red).semantics { contentDescription = "Live" })
            }
        }
        DropdownMenu(
            expanded = menu,
            onDismissRequest = closeMenu,
            containerColor = colors.popup,
            // The finger that is still down is to stay with the tab.
            properties = PopupProperties(focusable = !held),
        ) {
            DropdownMenuItem(
                text = { Text("Close") },
                leadingIcon = { Icon(painterResource(R.drawable.close), null, Modifier.size(20.dp)) },
                onClick = {
                    closeMenu()
                    Tabs.close(chat)
                },
            )
        }
    }
}
