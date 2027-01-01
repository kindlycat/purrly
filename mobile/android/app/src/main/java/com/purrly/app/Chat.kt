package com.purrly.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import uniffi.purrly_ffi.Cards
import uniffi.purrly_ffi.Connection
import uniffi.purrly_ffi.History
import uniffi.purrly_ffi.Moderation
import uniffi.purrly_ffi.ModerationException
import uniffi.purrly_ffi.Row

/** An open channel. Keeps its rows also while another one is shown. */
class Chat(name: String) {
    private val layouter = Layouter()
    private val channel = client.openChannel(name, layouter)
    val id = channel.login()

    var connection by mutableStateOf<Connection>(Connection.Connecting)
        private set
    var history by mutableStateOf(History.LOADING)
        private set

    /** What is shown over the top, unless the user hid it. */
    var cards by mutableStateOf(Cards(pin = null, prediction = null, poll = null))
        private set

    /** The ids of those that are shown in full. */
    var expandedCards by mutableStateOf(emptySet<String>())

    /** How far they reach over the messages, while they are not. In pixels. */
    var topSpace = 0
        set(new) {
            if (field == new) return
            field = new
            list?.leaveTopSpace()
        }

    /** Whether the newest message is out of view. */
    var scrolledUp by mutableStateOf(false)
        private set

    /** Whether somebody mentioned the user since this was last shown. */
    var mentioned by mutableStateOf(false)

    /** Whether the user moderates the channel. */
    var moderates by mutableStateOf(false)
        private set

    /** Why the pinned message could not be changed. */
    var pinProblem by mutableStateOf<ModerationException?>(null)
    private val scope = MainScope()

    /** The message that the menu is open for. */
    var menu by mutableStateOf<Row?>(null)

    /** The message that the sheet for moderators is open for. */
    var moderated by mutableStateOf<Row?>(null)

    /** The thread that is shown in a sheet. */
    var thread by mutableStateOf<MessageThread?>(null)

    val rows = ArrayList<LaidRow>()

    /** How many rows were dropped so far. */
    private var dropped = 0

    /** The message being written. Stays when another channel is shown. */
    val draft = Draft(channel)

    /** The list that shows the rows, while there is one. */
    var list: ChatList? = null

    init {
        layouter.deliver = ::take
    }

    fun show(look: Look) = layouter.set(look)

    fun setFollowing(follows: Boolean) {
        if (scrolledUp == !follows) return
        scrolledUp = !follows
        channel.setScrolledUp(scrolledUp)
    }

    /**
     * Whether the row has the other background, if they alternate. Does not change
     * when older rows are dropped.
     */
    fun isOdd(index: Int) = (index + dropped) % 2 == 1

    fun reconnect() = channel.reconnect()
    fun retryHistory() = channel.retryHistory()
    suspend fun mentions() = layouter.mentions()
    suspend fun moderate(action: Moderation) = channel.moderate(action)

    fun setLive(live: Boolean) = channel.setLive(live)

    suspend fun setBlocked(row: Row, blocked: Boolean) = channel.setBlocked(row.userId, row.login, row.name, blocked)

    /** Unpins the pinned message, or changes for how long it is pinned. */
    fun changePin(action: Moderation) {
        scope.launch {
            try {
                moderate(action)
            } catch (failed: ModerationException) {
                pinProblem = failed
            }
        }
    }

    /** Until they fail to load again. */
    fun dismissHistory() {
        history = History.LOADED
    }

    fun showThread(id: String) {
        thread = MessageThread(id, emptyList()).updated(rows)
    }

    fun close() {
        layouter.close()
        channel.leave()
        draft.close()
    }

    private fun take(step: Step) {
        when (step) {
            is Step.Connected -> connection = step.connection
            is Step.Loaded -> history = step.history
            is Step.Shown -> show(step.cards)
            is Step.Moderates -> moderates = step.moderates
            Step.Mentioned -> if (list == null || Tabs.selected != id || !isInFront) {
                mentioned = true
                MentionSound.play()
            }
            is Step.All -> {
                rows.clear()
                rows.addAll(step.rows)
                list?.reload()
            }
            is Step.Rows -> {
                val gone = step.removed.map { rows[it].row.key }.toSet()
                thread = thread?.without(gone)
                update(step)
                thread = thread?.updated(rows)
            }
        }
    }

    private fun show(new: Cards) {
        // A result starts like a new card.
        for ((old, round) in listOf(cards.prediction to new.prediction, cards.poll to new.poll)) {
            if (round == null || round.closesAt != null) continue
            if (old?.id != round.id || old.closesAt != null) expandedCards -= round.id
        }
        cards = new
    }

    private fun update(step: Step.Rows) {
        val list = list
        for (index in step.removed.asReversed()) {
            rows.removeAt(index)
            list?.removed(index, 1)
        }
        // Each run of rows that follow one another at once.
        var start = 0
        while (start < step.added.size) {
            var end = start + 1
            while (end < step.added.size && step.added[end].first == step.added[end - 1].first + 1) end++
            val at = step.added[start].first
            rows.addAll(at, step.added.subList(start, end).map { it.second })
            list?.inserted(at, end - start)
            start = end
        }
        for ((index, row) in step.changed) {
            rows[index] = row
            list?.changed(index)
        }
        if (step.dropped > 0) {
            rows.subList(0, step.dropped).clear()
            dropped += step.dropped
            list?.removed(0, step.dropped)
        }
        list?.updated()
    }
}
