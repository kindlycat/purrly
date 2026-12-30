package com.purrly.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import uniffi.purrly_ffi.Channel
import uniffi.purrly_ffi.PanelEmote
import uniffi.purrly_ffi.Row
import uniffi.purrly_ffi.SendException
import uniffi.purrly_ffi.Suggestion

/** A message being written in a channel. */
class Draft(private val channel: Channel) {
    /** As it is sent, with the names of emotes. */
    var text by mutableStateOf("")
        private set
    var suggestions by mutableStateOf(emptyList<Suggestion>())
        private set
    var replyTo by mutableStateOf<Row?>(null)
        private set
    var problem by mutableStateOf<String?>(null)

    /** Whether the emote panel is open. */
    var showsEmotes by mutableStateOf(false)

    /** Whether the search field of that panel is being used. */
    var searchesEmotes by mutableStateOf(false)

    /** The field it is written in, while it is shown there. */
    var field: MessageField? = null
        set(new) {
            field = new
            if (new != null && wantsKeyboard) new.type()
            if (new != null) wantsKeyboard = false
        }

    /** What the field is to continue with. */
    var written: CharSequence = ""
    var cursor = 0

    /** Whether the field is to get the keyboard once it shows this. */
    private var wantsKeyboard = false
    var sending by mutableStateOf(false)
        private set

    /** How many messages were sent, after which the recent emotes may differ. */
    var sentCount by mutableStateOf(0)
        private set

    /** What the suggestions were asked for, and how much of it they replace. */
    private var asked = ""
    private var replaces = 0

    /** Emotes that are to be shown, as they are written, until their pictures are there. */
    private var awaited = emptySet<String>()

    /** The text whose mentions were last coloured. */
    private var colored: String? = null
    private val scope = MainScope()
    private val pictureLoaded: () -> Unit = { if (awaited.isNotEmpty()) showEmotes() }

    init {
        Pictures.listeners.add(pictureLoaded)
    }

    fun close() {
        Pictures.listeners.remove(pictureLoaded)
        scope.cancel()
    }

    fun reply(row: Row?) {
        replyTo = row
        problem = null
        if (row != null) type()
    }

    private fun type() {
        val field = field
        if (field != null) field.type() else wantsKeyboard = true
    }

    /** Closes the emote panel for the keyboard, or the other way round. */
    fun toggleEmotes() {
        if (showsEmotes) {
            // The panel closes when the keyboard has covered it.
            type()
        } else {
            showsEmotes = true
            field?.hideKeyboard()
        }
    }

    fun closeEmotes() {
        showsEmotes = false
        searchesEmotes = false
    }

    suspend fun emotes() = channel.emotes()

    /** Writes `@name` where the cursor is. Does not open the keyboard. */
    fun mention(name: String) = write("@$name")

    /** Writes an emote or emoji from the panel where the cursor is. */
    fun insert(emote: PanelEmote) {
        val image = emote.image
        if (image != null) return write(emote.text, image)
        val field = field ?: return
        field.put(field.selectionStart, field.selectionEnd, emote.text)
    }

    /** Writes a word where the cursor is. With the `image` of an emote, that covers it. */
    private fun write(word: String, image: String? = null) {
        val field = field ?: return
        val text = field.text
        val start = field.selectionStart
        val end = field.selectionEnd
        val before = if (start == 0 || text[start - 1].isWhitespace()) "" else " "
        val spaced = end < text.length && text[end].isWhitespace()
        val new = "$before$word" + if (spaced) "" else " "
        field.put(start, end, new, cursor = start + new.length + if (spaced) 1 else 0)
        if (image != null) field.cover(start + before.length, word, image)
    }

    fun complete(suggestion: Suggestion) {
        val field = field ?: return
        val end = field.selectionEnd
        val start = end - replaces
        if (start < 0) return
        // In the middle of a message there may be a space already.
        val spaced = end < field.text.length && field.text[end] == ' '
        val new = suggestion.text + if (spaced) "" else " "
        field.put(start, end, new, cursor = start + suggestion.text.length + 1)
        suggestion.image?.let { field.cover(start, suggestion.text, it) }
        suggestions = emptyList()
    }

    /** The text in the field or its cursor changed. */
    fun edited() {
        val field = field ?: return
        val new = field.text.toString()
        if (new != text) {
            text = new
            problem = null
        }
        if (colored != new) colorMentions()
        showEmotes()
        val before = if (field.selectionStart == field.selectionEnd) field.wordsBefore(field.selectionEnd) else ""
        if (before == asked) return
        asked = before
        scope.launch {
            val found = if (before.isEmpty()) null else channel.suggestions(before)
            if (asked != before) return@launch
            replaces = found?.replaces?.toInt() ?: 0
            suggestions = found?.found.orEmpty()
        }
    }

    /** Shows the mentions in the colours of the users, if that is wanted. */
    fun colorMentions() {
        val asked = field?.text?.toString() ?: return
        colored = asked
        scope.launch {
            val wanted = PreferencesModel.values.colorsMentions && '@' in asked
            val found = if (wanted) channel.mentionsIn(asked) else emptyList()
            val field = field ?: return@launch
            // Otherwise it is asked again for the new text.
            if (field.text.toString() == asked) field.color(found)
        }
    }

    /**
     * Shows the emotes that were written as pictures, once there is something
     * after them, together with their codes and what is drawn over them. Those
     * without a picture yet follow when it is there. If `all`, also what may still
     * be written.
     */
    fun showEmotes(all: Boolean = false) {
        val asked = field?.text?.toString() ?: return
        if (asked.isEmpty()) {
            awaited = emptySet()
            return
        }
        scope.launch {
            val found = channel.emotesIn(asked)
            val field = field ?: return@launch
            // For another text it is asked again.
            if (field.text.toString() == asked) awaited = field.show(found, all, awaited)
        }
    }

    /**
     * Sends the text of another message at once. What is in the field stays
     * there. `sent` is only called if it worked.
     */
    fun send(copy: String, sent: () -> Unit) = send(copy, null, sent)

    /** If it is not sent, it stays in the field. */
    fun send(sent: () -> Unit) {
        val text = text
        val reply = replyTo
        send(text, reply?.id) {
            // Unless something else was written in the meantime.
            if (this.text == text) {
                this.text = ""
                written = ""
                field?.clear()
            }
            if (replyTo?.key == reply?.key) replyTo = null
            sent()
        }
    }

    private fun send(text: String, reply: String?, sent: () -> Unit) {
        if (text.isBlank() || sending) return
        sending = true
        scope.launch {
            try {
                channel.send(text, reply)
                problem = null
                sentCount++
                sent()
            } catch (error: SendException) {
                problem = explain(error)
            }
            sending = false
        }
    }

    private fun explain(error: SendException) = when (error) {
        is SendException.SignedOut -> "You are not signed in."
        is SendException.TooLong -> "Too long by ${error.by} characters."
        is SendException.Command -> "Commands do not work in the app yet."
        is SendException.ReplyToDeleted -> "The message you reply to was deleted."
        else -> "There is no connection to the chat."
    }
}
