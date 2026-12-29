package com.purrly.app

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.lerp
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import uniffi.purrly_ffi.Connection
import uniffi.purrly_ffi.History

/**
 * Over the end of the chat, so that no message moves when they come and go: the
 * button back to the newest messages, the state of the connection, and what
 * failed.
 */
@Composable
fun StatusRows(chat: Chat, modifier: Modifier) {
    Column(modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally) {
        if (chat.scrolledUp) {
            Row(
                Modifier.padding(12.dp).shadow(6.dp, CircleShape).clip(CircleShape).background(colors.field)
                    .border(1.dp, colors.border, CircleShape)
                    .clickable { chat.list?.scrollToEnd() }
                    .padding(horizontal = 16.dp, vertical = 10.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(painterResource(R.drawable.arrow_down), null, Modifier.size(18.dp))
                Text("Newest messages", fontSize = 14.sp)
            }
        }
        when (chat.connection) {
            is Connection.Connecting -> Status("Connecting…", colors.muted)
            is Connection.Disconnected -> Status("No connection to the chat", colors.yellow) {
                Button("Retry") { chat.reconnect() }
            }
            is Connection.Connected -> {}
        }
        chat.draft.problem?.let { problem ->
            if (AccountModel.signedIn) Status(problem, colors.red) { Dismiss { chat.draft.problem = null } }
        }
        if (chat.history == History.FAILED) {
            Status("Earlier messages could not be loaded", colors.yellow) {
                Button("Retry") { chat.retryHistory() }
                Dismiss { chat.dismissHistory() }
            }
        }
    }
}

@Composable
private fun Status(text: String, accent: Color, actions: @Composable () -> Unit = {}) {
    Row(
        Modifier.padding(start = 12.dp, end = 12.dp, bottom = 6.dp).fillMaxWidth().heightIn(min = 36.dp)
            .clip(RoundedCornerShape(8.dp))
            // Opaque, as it covers messages.
            .background(lerp(colors.background, accent, 0.18f))
            .padding(start = 10.dp, end = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(8.dp).clip(CircleShape).background(accent))
        Text(text, Modifier.weight(1f).padding(horizontal = 8.dp), fontSize = 13.sp, maxLines = 2)
        actions()
    }
}

@Composable
private fun Button(text: String, run: () -> Unit) {
    // All of the height can be tapped.
    Box(Modifier.heightIn(min = 36.dp).clickable(onClick = run), contentAlignment = Alignment.Center) {
        Text(
            text,
            Modifier.clip(CircleShape).background(colors.secondary).padding(horizontal = 11.dp, vertical = 3.dp),
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun Dismiss(run: () -> Unit) {
    Box(Modifier.size(36.dp).clickable(onClick = run), contentAlignment = Alignment.Center) {
        Icon(painterResource(R.drawable.close), "Dismiss", Modifier.size(18.dp))
    }
}
