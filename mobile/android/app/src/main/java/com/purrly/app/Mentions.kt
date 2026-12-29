package com.purrly.app

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import uniffi.purrly_ffi.Row

/** A message that mentions the user, in one of the open channels. */
data class Mention(val chat: Chat, val row: Row)

/**
 * The recent messages of all tabs that mention the user, newest first. `pick` is
 * told the one that was tapped, to reply to it.
 */
@Composable
fun MentionsSheet(pick: (Mention) -> Unit, dismiss: () -> Unit) {
    // `null` until they were looked for.
    var mentions by remember { mutableStateOf<List<Mention>?>(null) }
    LaunchedEffect(Unit) {
        // More may come while it is open.
        while (true) {
            val found = Tabs.chats.toList().flatMap { chat -> chat.mentions().map { Mention(chat, it) } }
            mentions = found.sortedByDescending { it.row.time }
            delay(1000)
        }
    }
    val preferences = PreferencesModel.values.inSheet()
    Sheet("Mentions", dismiss) {
        val shown = mentions.orEmpty()
        if (mentions?.isEmpty() == true) {
            Empty("No recent mentions", Modifier.align(Alignment.CenterHorizontally), R.drawable.mention)
        }
        LazyColumn(Modifier.padding(10.dp).clip(RoundedCornerShape(10.dp)).background(colors.field)) {
            // A key is only unique in its channel.
            itemsIndexed(shown, key = { _, it -> "${it.chat.id} ${it.row.key}" }) { index, mention ->
                Column(Modifier.fillMaxWidth().clickable { pick(mention) }.padding(8.dp)) {
                    Text("#${mention.chat.id}", Modifier.padding(start = 6.dp), color = colors.muted, fontSize = 12.sp)
                    // The whole of it is tapped, not its links.
                    MessageRow(mention.row, preferences, Modifier.fillMaxWidth(), taps = false)
                }
                if (index < shown.lastIndex) {
                    HorizontalDivider(Modifier.padding(horizontal = 10.dp), color = colors.separator)
                }
            }
        }
    }
}
