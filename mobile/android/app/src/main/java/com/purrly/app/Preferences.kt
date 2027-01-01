package com.purrly.app

import android.content.Context
import android.os.SystemClock
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.edit
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.reflect.KProperty
import uniffi.purrly_ffi.Names
import uniffi.purrly_ffi.Options
import uniffi.purrly_ffi.Theme

enum class Scheme { AUTO, LIGHT, DARK }

/**
 * The settings of the chat and the look of the app. Those that Purrly for
 * computers has too start out the same, but for the previews.
 */
data class Preferences(
    /** In sp. */
    val fontSize: Int = 15,
    val scheme: Scheme = Scheme.AUTO,
    val lightTheme: Theme = Theme.LATTE,
    val darkTheme: Theme = Theme.FRAPPE,
    val highlightsMentions: Boolean = true,
    /** `null` for the red of the theme. */
    val mentionColor: Int? = null,
    val highlightsOwn: Boolean = false,
    /** `null` for the green of the theme. */
    val ownColor: Int? = null,
    val liveFirst: Boolean = false,
    val keepsScreenOn: Boolean = true,
    val lines: Boolean = false,
    val alternates: Boolean = false,
    val compact: Boolean = false,
    val colorsMentions: Boolean = true,
    val adjustsNames: Boolean = true,
    val names: Names = Names.BOTH,
    val time: TimeStyle = TimeStyle.OFF,
    val maxRows: Int = 1000,
    val mentionSound: Boolean = true,
    val previewsImages: Boolean = false,
    /** In megabytes. */
    val maxImageSize: Int = 10,
    val previewsClips: Boolean = true,
    val previewsOnTap: Boolean = false,
    val allowsDuplicates: Boolean = true,
    val animatesEmotes: Boolean = true,
    val usesProxy: Boolean = false,
) {
    /** What of it the core needs. */
    val options
        get() = Options(
            names = names,
            maxRows = maxRows.toUInt(),
            allowDuplicates = allowsDuplicates,
            proxy = usesProxy,
        )

    fun save() = file.edit {
        clear()
        putInt("fontSize", fontSize)
        putString("scheme", scheme.name)
        putString("lightTheme", lightTheme.name)
        putString("darkTheme", darkTheme.name)
        putBoolean("highlightsMentions", highlightsMentions)
        mentionColor?.let { putInt("mentionColor", it) }
        putBoolean("highlightsOwn", highlightsOwn)
        ownColor?.let { putInt("ownColor", it) }
        putBoolean("liveFirst", liveFirst)
        putBoolean("keepsScreenOn", keepsScreenOn)
        putBoolean("lines", lines)
        putBoolean("alternates", alternates)
        putBoolean("compact", compact)
        putBoolean("colorsMentions", colorsMentions)
        putBoolean("adjustsNames", adjustsNames)
        putString("names", names.name)
        putString("time", time.name)
        putInt("maxRows", maxRows)
        putBoolean("mentionSound", mentionSound)
        putBoolean("previewsImages", previewsImages)
        putInt("maxImageSize", maxImageSize)
        putBoolean("previewsClips", previewsClips)
        putBoolean("previewsOnTap", previewsOnTap)
        putBoolean("allowsDuplicates", allowsDuplicates)
        putBoolean("animatesEmotes", animatesEmotes)
        putBoolean("usesProxy", usesProxy)
    }

    companion object {
        private val file get() = appContext.getSharedPreferences("preferences", Context.MODE_PRIVATE)

        /** Settings that were not saved, such as new ones, have their default. */
        fun saved(): Preferences {
            val file = file
            val new = Preferences()
            fun flag(key: String, default: Boolean) = file.getBoolean(key, default)
            fun color(key: String) = if (file.contains(key)) file.getInt(key, 0) else null
            return Preferences(
                fontSize = file.getInt("fontSize", new.fontSize),
                scheme = named(file.getString("scheme", null), new.scheme),
                lightTheme = named(file.getString("lightTheme", null), new.lightTheme),
                darkTheme = named(file.getString("darkTheme", null), new.darkTheme),
                highlightsMentions = flag("highlightsMentions", new.highlightsMentions),
                mentionColor = color("mentionColor"),
                highlightsOwn = flag("highlightsOwn", new.highlightsOwn),
                ownColor = color("ownColor"),
                liveFirst = flag("liveFirst", new.liveFirst),
                keepsScreenOn = flag("keepsScreenOn", new.keepsScreenOn),
                lines = flag("lines", new.lines),
                alternates = flag("alternates", new.alternates),
                compact = flag("compact", new.compact),
                colorsMentions = flag("colorsMentions", new.colorsMentions),
                adjustsNames = flag("adjustsNames", new.adjustsNames),
                names = named(file.getString("names", null), new.names),
                time = named(file.getString("time", null), new.time),
                maxRows = file.getInt("maxRows", new.maxRows),
                mentionSound = flag("mentionSound", new.mentionSound),
                previewsImages = flag("previewsImages", new.previewsImages),
                maxImageSize = file.getInt("maxImageSize", new.maxImageSize),
                previewsClips = flag("previewsClips", new.previewsClips),
                previewsOnTap = flag("previewsOnTap", new.previewsOnTap),
                allowsDuplicates = flag("allowsDuplicates", new.allowsDuplicates),
                animatesEmotes = flag("animatesEmotes", new.animatesEmotes),
                usesProxy = flag("usesProxy", new.usesProxy),
            )
        }

        private inline fun <reified T : Enum<T>> named(name: String?, default: T): T =
            enumValues<T>().firstOrNull { it.name == name } ?: default
    }
}

/** The settings in use. Only changed on the main thread. */
object PreferencesModel {
    var values by mutableStateOf(Preferences.saved())
        private set

    fun change(change: Preferences.() -> Preferences) {
        val old = values
        val new = old.change()
        if (new == old) return
        values = new
        new.save()
        updateColors()
        if (new.options != old.options) client.setOptions(new.options)
        if (new.options.proxy != old.options.proxy) Pictures.tryMissingAgain()
    }
}

/** How the time before a message is written. */
enum class TimeStyle(pattern: String?) {
    OFF(null),
    HH_MM("HH:mm"), H_MM("H:mm"), HH_MM_SS("HH:mm:ss"), H_MM_SS("H:mm:ss"),
    HH_MM_A("hh:mm a"), H_MM_A("h:mm a"), HH_MM_SS_A("hh:mm:ss a"), H_MM_SS_A("h:mm:ss a");

    private val formatter = pattern?.let { DateTimeFormatter.ofPattern(it, Locale.US) }

    /** `time` is in unix milliseconds, 0 when it is not known. */
    fun text(time: ULong): String? {
        if (formatter == null || time == 0uL) return null
        return formatter.format(Instant.ofEpochMilli(time.toLong()).atZone(ZoneId.systemDefault()))
    }
}

/** A value of the screens that is kept for the next start. */
class Kept<T : Any>(private val key: String, private val default: T) {
    private val file = appContext.getSharedPreferences("screens", Context.MODE_PRIVATE)
    private var value by mutableStateOf(read())

    @Suppress("UNCHECKED_CAST")
    private fun read(): T = when (default) {
        is String -> file.getString(key, default)
        is Boolean -> file.getBoolean(key, default)
        is Int -> file.getInt(key, default)
        is Float -> file.getFloat(key, default)
        else -> error("cannot be kept")
    } as T

    operator fun getValue(owner: Any?, property: KProperty<*>): T = value

    operator fun setValue(owner: Any?, property: KProperty<*>, new: T) {
        if (new == value) return
        value = new
        file.edit {
            when (new) {
                is String -> putString(key, new)
                is Boolean -> putBoolean(key, new)
                is Int -> putInt(key, new)
                is Float -> putFloat(key, new)
            }
        }
    }
}

/** What plays the streams. */
enum class PlayerKind {
    /** Twitch's own, in a web view. */
    TWITCH,

    /** ExoPlayer, with buttons of our own. */
    NATIVE,
}

/** Which channel's stream is shown. It is not kept for the next start. */
object Watching {
    /** Empty without a player. It stays when another tab is selected. */
    var channel by mutableStateOf("")
        private set

    /** The user hid the player, so it does not open by itself any more. */
    private var hidden = false

    /** Whether the channel was live while it was shown. */
    private var wasLive = false
    private var offlineSince: Long? = null

    fun show(channel: String) {
        hidden = false
        set(channel)
    }

    fun hide() {
        hidden = true
        set("")
    }

    /** Its tab was closed, or the player was turned off. */
    fun close() = set("")

    /** A setting of the player was turned on, which takes back that the player was hidden. */
    fun turnedOn(live: List<String>, selected: String?) {
        hidden = false
        open(live, selected)
    }

    /**
     * Called after each check of who is live. [new] are those that were not at
     * the check before. Only the channel of the current tab opens the player.
     */
    fun checked(live: Set<String>, new: List<String>, selected: String?) {
        if (channel in live) {
            wasLive = true
            offlineSince = null
        } else if (wasLive) {
            // A stream that drops for a moment comes back.
            val now = SystemClock.elapsedRealtime()
            val since = offlineSince ?: now.also { offlineSince = it }
            // The small window has nothing but the stream.
            if (now - since > 50_000 && !StreamWindow.isSmall) set("")
        }
        open(new, selected)
    }

    private fun open(candidates: List<String>, selected: String?) {
        if (channel.isNotEmpty() || hidden || !Screen.showsPlayer || !Screen.opensStreams) return
        if (selected == null || selected !in candidates) return
        set(selected)
        wasLive = true
    }

    private fun set(new: String) {
        channel = new
        wasLive = false
        offlineSince = null
    }
}

/** The quality follows the connection. */
const val AUTO_QUALITY = 0

/** More than any stream has. */
const val BEST_QUALITY = 10_000

/** What the screens look like, apart from the settings. */
object Screen {
    /** Whether there is a player at all. */
    var showsPlayer by Kept("showsPlayer", true)

    /** Whether it opens by itself for a channel that goes live. */
    var opensStreams by Kept("opensStreams", true)

    /** Whether the chat is shown without the tabs above it. */
    var hidesTabs by Kept("hidesTabs", false)

    /**
     * How high the stream is with the chat below it, as a share of what its width
     * needs.
     */
    var streamShare by Kept("streamShare", 1f)

    /** How wide the chat is with the stream to the left of it, in dp. */
    var chatWidth by Kept("chatWidth", 300f)

    /** In dp, without the bar of the system below it. 0 until it was shown. */
    var keyboardHeight by Kept("keyboardHeight", 0f)
    var emoteTab by Kept("emoteTab", 1)

    /** The height of the video that the user chose, or [AUTO_QUALITY]. */
    var quality by Kept("quality", AUTO_QUALITY)

    /** How high it is with [AUTO_QUALITY], at most. */
    var qualityLimit by Kept("qualityLimit", BEST_QUALITY)

    /** The same in the cellular network. */
    var cellularQualityLimit by Kept("cellularQualityLimit", BEST_QUALITY)

    /** Whether Twitch's player gets another look. */
    var stylesPlayer by Kept("stylesPlayer", false)

    /** Whether that look and our own player tell how far the stream is behind. */
    var showsDelay by Kept("showsDelay", true)
    private var playerName by Kept("player", PlayerKind.TWITCH.name)
    var player: PlayerKind
        get() = PlayerKind.entries.firstOrNull { it.name == playerName } ?: PlayerKind.TWITCH
        set(new) {
            playerName = new.name
        }
}
