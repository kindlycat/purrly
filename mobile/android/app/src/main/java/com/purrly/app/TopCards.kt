package com.purrly.app

import android.text.format.DateUtils
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import uniffi.purrly_ffi.Moderation
import uniffi.purrly_ffi.Pin
import uniffi.purrly_ffi.Round
import uniffi.purrly_ffi.RoundOption
import kotlin.math.max
import kotlin.math.roundToInt

private val Round.isOver get() = closesAt == null

/**
 * What the user hid. It stays hidden until the app is started again, also when
 * the channel is closed and opened.
 */
private object HiddenCards {
    private var pins by mutableStateOf(emptySet<String>())
    private var rounds by mutableStateOf(emptySet<String>())
    private var results by mutableStateOf(emptySet<String>())

    fun has(pin: Pin) = pin.row.id in pins
    fun hide(pin: Pin) {
        pins += pin.row.id
    }

    /** The result is shown even if the rest was hidden before. */
    fun has(round: Round) = round.id in if (round.isOver) results else rounds
    fun hide(round: Round) {
        if (round.isOver) results += round.id else rounds += round.id
    }
}

/**
 * The cards over the top of the chat: the prediction, the poll and the pinned
 * message. They cover messages, so that these do not move.
 */
@Composable
fun TopCards(chat: Chat, modifier: Modifier = Modifier) {
    val cards = chat.cards
    // Changes when the time of a card is over.
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    val ends = listOfNotNull(cards.prediction?.shownUntil, cards.poll?.shownUntil).map { it.toLong() }.sorted()
    LaunchedEffect(ends) {
        now = System.currentTimeMillis()
        for (end in ends) {
            // A little later, so that it is over by then.
            delay(max(0, end - System.currentTimeMillis()) + 50)
            now = System.currentTimeMillis()
        }
    }
    fun shown(round: Round?) =
        round?.takeIf { card -> !HiddenCards.has(card) && card.shownUntil.let { it == null || it.toLong() > now } }

    val prediction = shown(cards.prediction)
    val poll = shown(cards.poll)
    val pin = cards.pin?.takeIf { !HiddenCards.has(it) }
    val ids = listOfNotNull(prediction?.id, poll?.id, pin?.row?.id)
    val expanded = ids.any { it in chat.expandedCards }
    DisposableEffect(chat, ids.isEmpty()) {
        // Without the cards nothing may be left, also if one was shown in full.
        if (ids.isEmpty()) chat.topSpace = 0
        onDispose { chat.topSpace = 0 }
    }
    chat.pinProblem?.let { problem ->
        val close = { chat.pinProblem = null }
        val title = "The pinned message was not changed"
        if (problem.needsSignIn) {
            Question(title, "Sign in", close, problem.explanation, run = SignInModel::start)
        } else {
            Notice(title, problem.explanation, close)
        }
    }
    if (ids.isEmpty()) return

    fun toggle(id: String) {
        chat.expandedCards = if (id in chat.expandedCards) chat.expandedCards - id else chat.expandedCards + id
    }
    Column(
        // Those shown in full cover messages, so that nothing moves.
        modifier.fillMaxWidth().onSizeChanged { if (!expanded) chat.topSpace = it.height }
            .padding(start = 6.dp, end = 6.dp, top = 4.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        for ((round, isPoll) in listOf(prediction to false, poll to true)) {
            if (round != null) RoundCard(chat, round, isPoll, round.id in chat.expandedCards) { toggle(round.id) }
        }
        if (pin != null) PinCard(chat, pin, pin.row.id in chat.expandedCards) { toggle(pin.row.id) }
    }
}

/**
 * The look of a card, with a line at its top that says what it is. A `notice` is
 * one that appears by itself.
 */
@Composable
private fun Card(
    icon: Int, label: String, notice: Boolean, buttons: @Composable () -> Unit, content: @Composable ColumnScope.() -> Unit,
) {
    val shape = RoundedCornerShape(if (notice) 12.dp else 8.dp)
    Column(
        Modifier.fillMaxWidth().shadow(4.dp, shape).clip(shape)
            .background(if (notice) colors.notice else colors.field)
            .then(if (notice) Modifier.border(1.dp, colors.noticeBorder, shape) else Modifier)
            // Taps beside the buttons do not reach the messages below.
            .pointerInput(Unit) { detectTapGestures {} }
            .padding(start = 10.dp, end = 2.dp, bottom = 8.dp),
    ) {
        Row(Modifier.heightIn(min = 36.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(painterResource(icon), null, Modifier.size(14.dp), tint = colors.muted)
            Text(
                label, Modifier.weight(1f).padding(start = 5.dp), color = colors.muted, fontSize = 12.sp,
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            buttons()
        }
        content()
    }
}

@Composable
private fun CardButton(icon: Int, label: String, run: () -> Unit) {
    Box(Modifier.size(40.dp, 36.dp).clickable(onClick = run), contentAlignment = Alignment.Center) {
        Icon(painterResource(icon), label, Modifier.size(18.dp))
    }
}

@Composable
private fun ExpandButton(expanded: Boolean, toggle: () -> Unit) =
    CardButton(if (expanded) R.drawable.collapse else R.drawable.expand, if (expanded) "Collapse" else "Expand", toggle)

/** A prediction or a poll: the question, and when expanded the options. */
@Composable
private fun RoundCard(chat: Chat, round: Round, isPoll: Boolean, expanded: Boolean, toggle: () -> Unit) {
    val context = LocalContext.current
    Card(if (isPoll) R.drawable.poll else R.drawable.trophy, state(round, isPoll), notice = true, buttons = {
        if (!round.isOver) {
            CardButton(R.drawable.open, if (isPoll) "Vote on Twitch" else "Bet on Twitch") {
                TwitchPage.show(context, TwitchPage.chat(chat.id))
            }
        }
        ExpandButton(expanded, toggle)
        CardButton(R.drawable.close, if (round.isOver) "Hide" else "Hide until the result") { HiddenCards.hide(round) }
    }) {
        Column(Modifier.padding(end = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
                round.title, fontWeight = FontWeight.SemiBold, fontSize = 15.sp,
                maxLines = if (expanded) Int.MAX_VALUE else 1, overflow = TextOverflow.Ellipsis,
            )
            if (expanded) {
                val total = round.options.sumOf { it.amount.toDouble() }
                Column(
                    Modifier.heightIn(max = 190.dp).verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    for (option in round.options) {
                        Option(option, if (total > 0) option.amount.toDouble() / total else 0.0, round.isOver && !option.won)
                    }
                }
            }
        }
    }
}

/** Says how long viewers can take part, or what won. */
@Composable
private fun state(round: Round, isPoll: Boolean): String {
    val what = if (isPoll) "Poll" else "Prediction"
    val closes = round.closesAt?.toLong()
    if (closes != null) {
        var left by remember(closes) { mutableLongStateOf(max(0, closes - System.currentTimeMillis())) }
        LaunchedEffect(closes) {
            while (left > 0) {
                // When the next second begins.
                delay(left % 1000 + 1)
                left = max(0, closes - System.currentTimeMillis())
            }
        }
        return "$what · closes in ${DateUtils.formatElapsedTime((left + 999) / 1000)}"
    }
    val winners = round.options.filter { it.won }
    return when {
        winners.size == 1 -> "$what · ${winners[0].title} won"
        winners.isEmpty() -> if (isPoll) "Poll · no votes" else "Prediction · result"
        else -> "Poll · tie"
    }
}

/** An option over a bar as long as its share. */
@Composable
private fun Option(option: RoundOption, share: Double, lost: Boolean) {
    val bar = (if (option.pink) colors.purple else colors.blue).copy(alpha = 0.35f)
    val weight = if (option.won) FontWeight.SemiBold else FontWeight.Normal
    Row(
        Modifier.fillMaxWidth().alpha(if (lost) 0.6f else 1f).clip(RoundedCornerShape(6.dp))
            .background(colors.noticeControl)
            .drawBehind { drawRect(bar, size = Size(size.width * share.toFloat(), size.height)) }
            .padding(horizontal = 8.dp, vertical = 5.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (option.won) Icon(painterResource(R.drawable.check), "Won", Modifier.size(14.dp))
        Text(
            option.title, Modifier.weight(1f), fontSize = 12.sp, fontWeight = weight, maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        Text(details(option), color = colors.muted, fontSize = 12.sp, fontWeight = weight, maxLines = 1)
        Text("${(share * 100).roundToInt()}%", fontSize = 12.sp, fontWeight = weight)
    }
}

private fun details(option: RoundOption): String {
    val amount = compact(option.amount.toLong())
    val viewers = option.viewers?.toLong()
    return when {
        viewers == null -> if (option.amount == 1uL) "1 vote" else "$amount votes"
        viewers == 1L -> "$amount points · 1 viewer"
        else -> "$amount points · ${compact(viewers)} viewers"
    }
}

/** The times that a pin can be given, in minutes. */
private val pinTimes = listOf(1, 5, 10, 15, 20, 30)

/** What a moderator can do about the pinned message. */
@Composable
private fun PinMenu(pin: Pin, change: (Moderation) -> Unit) {
    var open by remember { mutableStateOf(false) }
    // Whether the times are listed.
    var timed by remember { mutableStateOf(false) }
    val context = LocalContext.current
    Box {
        CardButton(R.drawable.moderate, "Moderate the pinned message") {
            timed = false
            open = true
        }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }, containerColor = colors.popup) {
            @Composable
            fun Item(title: String, icon: Int?, color: Color = colors.text, run: () -> Unit) = DropdownMenuItem(
                text = { Text(title, color = color) },
                leadingIcon = icon?.let { { Icon(painterResource(it), null, Modifier.size(20.dp), tint = color) } },
                onClick = run,
            )
            fun send(action: Moderation) {
                open = false
                change(action)
            }
            val end = pin.endsAt?.toLong()
            Text(
                if (end == null) {
                    "Pinned until the stream ends"
                } else {
                    "Unpins at ${DateUtils.formatDateTime(context, end, DateUtils.FORMAT_SHOW_TIME)}"
                },
                Modifier.padding(horizontal = 12.dp, vertical = 6.dp), color = colors.muted, fontSize = 12.sp,
            )
            if (timed) {
                for (minutes in pinTimes) {
                    Item("$minutes min", null) { send(Moderation.PinDuration(pin.row.id, (minutes * 60).toULong())) }
                }
                Item("When the stream ends", null) { send(Moderation.PinDuration(pin.row.id, null)) }
            } else {
                Item("Unpin after", R.drawable.clock) { timed = true }
                Item("Unpin for everyone", R.drawable.close, colors.red) { send(Moderation.Unpin(pin.row.id)) }
            }
        }
    }
}

/** The pinned message. Until expanded it is a single line. */
@Composable
private fun PinCard(chat: Chat, pin: Pin, expanded: Boolean, toggle: () -> Unit) {
    var isCut by remember(pin.row.id) { mutableStateOf(false) }
    val preferences = PreferencesModel.values.inSheet().copy(compact = true, time = TimeStyle.OFF)
    Card(R.drawable.pin, if (pin.by.isEmpty()) "Pinned" else "Pinned by ${pin.by}", notice = false, buttons = {
        if (chat.moderates) PinMenu(pin, chat::changePin)
        // Nothing to expand if all of it is shown.
        if (expanded || isCut) ExpandButton(expanded, toggle)
        CardButton(R.drawable.close, "Hide") { HiddenCards.hide(pin) }
    }) {
        if (expanded) {
            Column(Modifier.heightIn(max = 150.dp).verticalScroll(rememberScrollState())) {
                MessageRow(pin.row, preferences, Modifier.fillMaxWidth())
            }
        } else {
            MessageRow(pin.row, preferences, Modifier.fillMaxWidth(), lines = 1) { isCut = it }
        }
    }
}
