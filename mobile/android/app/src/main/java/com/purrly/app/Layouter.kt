package com.purrly.app

import android.os.Handler
import android.os.Looper
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.purrly_ffi.Cards
import uniffi.purrly_ffi.ChannelListener
import uniffi.purrly_ffi.Changed
import uniffi.purrly_ffi.Connection
import uniffi.purrly_ffi.History
import uniffi.purrly_ffi.Part
import uniffi.purrly_ffi.Row
import uniffi.purrly_ffi.Update
import java.util.concurrent.Executors

/** What a [Layouter] hands to the main thread. */
sealed interface Step {
    data class Connected(val connection: Connection) : Step
    data class Loaded(val history: History) : Step
    class Shown(val cards: Cards) : Step

    /** Whether the user moderates the channel. */
    data class Moderates(val moderates: Boolean) : Step

    /** Somebody mentioned the user. */
    data object Mentioned : Step
    class All(val rows: List<LaidRow>) : Step
    /** First the rows at `removed` go, then the others are applied. */
    class Rows(
        val removed: List<Int>,
        val added: List<Pair<Int, LaidRow>>,
        val changed: List<Pair<Int, LaidRow>>,
        val dropped: Int,
    ) : Step
}

/**
 * Lays out the rows of a channel in the background, and hands them to the main
 * thread in order.
 */
class Layouter : ChannelListener {
    /** Called on the main thread. To be set before the main thread is free. */
    var deliver: (Step) -> Unit = {}

    private val main = Handler(Looper.getMainLooper())

    /** The look that was last asked for. */
    @Volatile
    private var wanted: Look? = null

    // Everything below is only used while this is locked.
    private val lock = Any()
    private val rows = ArrayList<Row>()

    /** `null` until it is known how wide the list is: nothing is laid out before. */
    private var look: Look? = null

    private val previewChanged: (String) -> Unit = { url -> background.execute { layAgain(url) } }

    init {
        Previews.listeners.add(previewChanged)
    }

    fun close() {
        Previews.listeners.remove(previewChanged)
    }

    fun set(new: Look) {
        if (wanted == new) return
        wanted = new
        background.execute {
            synchronized(lock) {
                // Such as while a colour is being chosen: only the last one counts.
                if (look == new || wanted != new) return@synchronized
                look = new
                send(Step.All(rows.map { LaidRow(it, new) }))
            }
        }
    }

    /** Lays out the rows with this link again. */
    private fun layAgain(url: String): Unit = synchronized(lock) {
        val look = look ?: return
        val changed = rows.withIndex().filter { (_, row) -> row.parts.any { it is Part.Link && it.url == url } }
        if (changed.isEmpty()) return
        send(Step.Rows(emptyList(), emptyList(), changed.map { (index, row) -> index to LaidRow(row, look) }, 0))
    }

    /** The messages that mention the user, also while none are laid out. */
    suspend fun mentions(): List<Row> = withContext(Dispatchers.Default) {
        synchronized(lock) { rows.filter { it.mentionsMe && !it.own } }
    }

    // Never on the main thread.
    override fun changed(update: Update): Unit = synchronized(lock) {
        val removed = update.removed.map { it.toInt() }
        for (index in removed.asReversed()) rows.removeAt(index)
        for (added in update.added) rows.add(added.index.toInt(), added.row)
        for (changed in update.changed) rows[changed.index.toInt()] = changed.row
        val dropped = update.dropped.toInt()
        rows.subList(0, dropped).clear()
        val look = look
        val any = removed.isNotEmpty() || update.added.isNotEmpty() || update.changed.isNotEmpty() || dropped > 0
        if (look != null && any) {
            val lay = { changed: Changed -> changed.index.toInt() to LaidRow(changed.row, look) }
            send(Step.Rows(removed, update.added.map(lay), update.changed.map(lay), dropped))
        }
        if (update.mentioned) send(Step.Mentioned)
        update.connection?.let { send(Step.Connected(it)) }
        update.history?.let { send(Step.Loaded(it)) }
        update.cards?.let { send(Step.Shown(it)) }
        update.moderates?.let { send(Step.Moderates(it)) }
    }

    private fun send(step: Step) {
        main.post { deliver(step) }
    }

    private companion object {
        val background = Executors.newSingleThreadExecutor()
    }
}
