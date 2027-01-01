package com.purrly.app

import android.view.inputmethod.InputMethodManager
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import kotlinx.coroutines.launch
import uniffi.purrly_ffi.HoldStatus
import uniffi.purrly_ffi.Moderation
import uniffi.purrly_ffi.ModerationException
import uniffi.purrly_ffi.Row
import uniffi.purrly_ffi.RowKind

private class Action(val title: String, val icon: Int, val grave: Boolean = false, val run: () -> Unit)

/** What can be done with the message that was pressed for long. */
@Composable
fun MessageMenu(chat: Chat) {
    val context = LocalContext.current
    val view = LocalView.current
    val scope = rememberCoroutineScope()
    var error by remember { mutableStateOf<ModerationException?>(null) }
    var blocking by remember { mutableStateOf<Row?>(null) }

    fun moderate(moderation: Moderation) {
        scope.launch {
            try {
                chat.moderate(moderation)
            } catch (failed: ModerationException) {
                error = failed
            }
        }
    }

    fun setBlocked(row: Row, blocked: Boolean) {
        scope.launch {
            try {
                chat.setBlocked(row, blocked)
            } catch (failed: ModerationException) {
                error = failed
            }
        }
    }

    fun hideKeyboard() {
        context.getSystemService(InputMethodManager::class.java).hideSoftInputFromWindow(view.windowToken, 0)
    }

    /** What a moderator can do about a message that AutoMod holds. */
    fun review(row: Row) = listOf(
        Action("Allow", R.drawable.check) { moderate(Moderation.Allow(row.id)) },
        Action("Deny", R.drawable.close) { moderate(Moderation.Deny(row.id)) },
        Action("Ban", R.drawable.ban, grave = true) { moderate(Moderation.DenyAndBan(row.id, row.login, row.userId)) },
    )

    fun actions(row: Row): List<Action> = buildList {
        val signedIn = AccountModel.signedIn
        val hold = row.hold
        // A held message is not in the chat: it can only be decided about.
        if (hold != null) {
            if (signedIn && hold.status == HoldStatus.PENDING) addAll(review(row))
            return@buildList
        }
        // The menu of a message in a thread closes it for what leads back to the chat.
        val inThread = chat.thread != null
        if (signedIn && row.isThere) {
            add(Action("Reply", R.drawable.reply) {
                chat.thread = null
                chat.draft.reply(row)
            })
        }
        val name = row.mentionName
        if (signedIn && name != null) {
            add(Action("Mention", R.drawable.mention) {
                chat.thread = null
                chat.draft.mention(name)
            })
        }
        row.reply?.takeIf { !inThread }?.let { reply ->
            add(Action("View thread", R.drawable.thread) {
                hideKeyboard()
                chat.showThread(reply.thread)
            })
        }
        if (row.text.isNotEmpty()) add(Action("Copy", R.drawable.copy) { copy(context, row.text) })
        if (signedIn && row.text.isNotEmpty() && row.kind !is RowKind.Notice) {
            add(Action("Copy & send", R.drawable.send) {
                chat.thread = null
                copy(context, row.text)
                chat.draft.send(row.text) { chat.list?.scrollToEnd() }
            })
        }
        if (signedIn && !row.own && row.login.isNotEmpty()) {
            if (client.isBlocked(row.userId)) {
                add(Action("Unblock", R.drawable.person) { setBlocked(row, false) })
            } else {
                add(Action("Block", R.drawable.block_user) {
                    hideKeyboard()
                    blocking = row
                })
            }
            add(Action("Report", R.drawable.flag) { TwitchPage.show(context, TwitchPage.report(row.login)) })
        }
        if (signedIn && chat.moderates && row.canModerate) {
            add(Action("Moderate", R.drawable.moderate) {
                hideKeyboard()
                chat.moderated = row
            })
        }
    }

    chat.menu?.let { row ->
        val actions = remember(row) { actions(row) }
        if (actions.isEmpty()) {
            LaunchedEffect(row) { chat.menu = null }
        } else {
            Sheet(null, { chat.menu = null }, whole = true) {
                for (action in actions) {
                    SheetAction(action.title, action.icon, if (action.grave) colors.red else colors.text) {
                        chat.menu = null
                        action.run()
                    }
                }
            }
        }
    }
    blocking?.let { row ->
        Question(
            "Block ${row.name}?",
            confirm = "Block",
            dismiss = { blocking = null },
            text = "Their messages are hidden, except in channels you moderate.",
        ) { setBlocked(row, true) }
    }
    error?.let { failed ->
        if (failed.needsSignIn) {
            Question(failed.explanation, confirm = "Sign in", dismiss = { error = null }, run = SignInModel::start)
        } else {
            Notice(failed.explanation) { error = null }
        }
    }
}
