package com.purrly.app

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import uniffi.purrly_ffi.Moderation
import uniffi.purrly_ffi.ModerationException
import uniffi.purrly_ffi.timeoutSecs
import uniffi.purrly_ffi.Row as Message

/** Whether it can be pinned. */
val Message.isThere get() = id.isNotEmpty() && !deleted

/** The messages of other moderators and the broadcaster can only be pinned. */
private val Message.canDelete get() = isThere && (own || !moderates)
private val Message.canBan get() = !own && !moderates

/** Whether there is something that a moderator can do about it. */
val Message.canModerate get() = login.isNotEmpty() && (canBan || isThere)

val ModerationException.explanation
    get() = when (this) {
        is ModerationException.SignedOut -> "You are not signed in."
        is ModerationException.NotAllowed -> "Sign in again to allow the app to moderate."
        is ModerationException.Refused -> "Twitch refused it: $reason"
        is ModerationException.Failed -> "That did not work. Try again in a moment."
    }

/** Whether signing in helps. */
val ModerationException.needsSignIn
    get() = this is ModerationException.SignedOut || this is ModerationException.NotAllowed

private val timeouts = listOf(
    "1s" to 1uL, "10s" to 10uL, "1m" to 60uL, "10m" to 600uL,
    "30m" to 1800uL, "1h" to 3600uL, "2h" to 7200uL, "3h" to 10800uL,
)

/** What a moderator can do about a message and its sender. */
@Composable
fun ModerationSheet(chat: Chat, row: Message, dismiss: () -> Unit) {
    var running by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<ModerationException?>(null) }
    val scope = rememberCoroutineScope()

    fun run(action: Moderation) {
        if (running) return
        running = true
        error = null
        scope.launch {
            try {
                chat.moderate(action)
                dismiss()
            } catch (failed: ModerationException) {
                error = failed
            }
            running = false
        }
    }

    Sheet(null, dismiss, whole = true) {
        Column(
            Modifier.verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, bottom = 16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Row {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(row.name, fontWeight = FontWeight.SemiBold, fontSize = 17.sp)
                    if (row.text.isNotEmpty()) {
                        Text(
                            row.text, color = colors.muted, fontSize = 14.sp, maxLines = 5,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                if (running) CircularProgressIndicator(Modifier.size(24.dp))
            }
            error?.let { error ->
                Column {
                    Text(error.explanation, color = colors.red, fontSize = 13.sp)
                    if (error.needsSignIn) {
                        TextButton(onClick = {
                            dismiss()
                            SignInModel.start()
                        }) { Text("Sign in") }
                    }
                }
            }
            val card = Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(colors.field)
            if (row.isThere) {
                Column(card) {
                    SheetAction("Pin message", R.drawable.pin) { run(Moderation.Pin(row.id)) }
                    if (row.canDelete) {
                        HorizontalDivider(color = colors.separator)
                        SheetAction("Delete message", R.drawable.delete) { run(Moderation.Delete(row.id)) }
                    }
                }
            }
            if (row.canBan) {
                Timeout(card) { run(Moderation.Timeout(row.login, row.userId, it)) }
                Column(card) {
                    SheetAction("Permanently ban", R.drawable.ban, colors.red) {
                        run(Moderation.Ban(row.login, row.userId))
                    }
                    HorizontalDivider(color = colors.separator)
                    // Always there: Twitch does not tell moderators who is banned.
                    SheetAction("Remove timeout or ban", R.drawable.undo) {
                        run(Moderation.Unban(row.login, row.userId))
                    }
                }
            }
        }
    }
}

@Composable
private fun Timeout(modifier: Modifier, run: (ULong) -> Unit) {
    var typed by remember { mutableStateOf("") }
    var bad by remember { mutableStateOf(false) }
    fun runTyped() {
        if (typed.isBlank()) return
        val secs = timeoutSecs(typed)
        if (secs != null) run(secs) else bad = true
    }
    Column(modifier.padding(start = 24.dp, end = 16.dp, bottom = 12.dp)) {
        Row(
            Modifier.heightIn(min = 52.dp),
            horizontalArrangement = Arrangement.spacedBy(16.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(painterResource(R.drawable.clock), null, Modifier.size(22.dp))
            Text("Timeout")
            BasicTextField(
                value = typed,
                onValueChange = {
                    typed = it
                    bad = false
                },
                modifier = Modifier.weight(1f),
                singleLine = true,
                textStyle = TextStyle(color = colors.text, fontSize = 16.sp, textAlign = TextAlign.End),
                cursorBrush = SolidColor(colors.link),
                keyboardOptions = KeyboardOptions(
                    capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false, imeAction = ImeAction.Done,
                ),
                keyboardActions = KeyboardActions(onDone = { runTyped() }),
                decorationBox = { field ->
                    if (typed.isEmpty()) {
                        Text("Custom", Modifier.fillMaxWidth(), color = colors.muted, textAlign = TextAlign.End)
                    }
                    field()
                },
            )
            if (typed.isNotEmpty()) TextButton(onClick = ::runTyped) { Text("Apply") }
        }
        if (bad) {
            Text(
                "Type seconds, or like 10m or 1h30m. Two weeks at most.", Modifier.padding(bottom = 8.dp),
                color = colors.red, fontSize = 13.sp,
            )
        }
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
            maxItemsInEachRow = 4,
        ) {
            for ((label, secs) in timeouts) {
                Text(
                    label,
                    Modifier.weight(1f).clip(CircleShape).background(colors.secondary).clickable { run(secs) }
                        .padding(vertical = 10.dp),
                    textAlign = TextAlign.Center,
                    fontSize = 14.sp,
                )
            }
        }
    }
}
