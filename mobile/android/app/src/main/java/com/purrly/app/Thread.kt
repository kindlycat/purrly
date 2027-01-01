package com.purrly.app

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import uniffi.purrly_ffi.Row

/**
 * The messages of a thread that the chat has: the one that started it, whose `id`
 * this is, and the replies.
 */
data class MessageThread(val id: String, val rows: List<Row>) {
    /**
     * Takes them from the rows of the chat. Those that were dropped there since
     * then stay.
     */
    fun updated(all: List<LaidRow>): MessageThread {
        val found = all.map { it.row }.filter { it.id == id || it.reply?.thread == id }
        val keys = found.map { it.key }.toSet()
        return copy(rows = rows.filter { it.key !in keys } + found)
    }

    /** Those of blocked users go. */
    fun without(keys: Set<ULong>) =
        if (rows.none { it.key in keys }) this else copy(rows = rows.filter { it.key !in keys })
}

@Composable
fun ThreadSheet(chat: Chat, thread: MessageThread, dismiss: () -> Unit) = Sheet("Thread", dismiss) {
    val preferences = PreferencesModel.values
    LazyColumn(
        Modifier.padding(10.dp).clip(RoundedCornerShape(10.dp)).background(colors.background)
            .padding(vertical = 6.dp),
    ) {
        itemsIndexed(thread.rows, key = { _, it -> it.key.toLong() }) { index, row ->
            MessageRow(row, preferences, Modifier.fillMaxWidth(), chat = chat, odd = index % 2 == 1)
        }
    }
}
