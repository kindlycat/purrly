package com.purrly.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.SystemClock
import android.util.LruCache
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.purrly_ffi.ChannelSuggestion
import uniffi.purrly_ffi.FollowedChannel
import uniffi.purrly_ffi.FollowsException
import uniffi.purrly_ffi.FoundChannels
import uniffi.purrly_ffi.LiveChannel
import uniffi.purrly_ffi.OpenException
import java.net.URL

/**
 * The channels that the user follows. Kept while the app runs, so that they are
 * there at once the next time.
 */
private object Follows {
    /** Those that are live. `null` until they are known. */
    var live by mutableStateOf<List<LiveChannel>?>(null)
        private set

    /** All of them, by name. `null` until they are known. */
    var all by mutableStateOf<List<FollowedChannel>?>(null)
        private set

    /** Whether some of it could not be loaded. */
    var failed by mutableStateOf(false)
        private set

    /** Whose they are. */
    private var login: String? = null

    // When they were loaded, or 0.
    var loaded by mutableLongStateOf(0)
        private set
    private var allLoaded = 0L
    private var loading: Job? = null

    /** Whether `loading` is for all of them. */
    private var loadingAll = false

    /** Goes on when the screen that asked is closed. */
    private val scope = MainScope()

    /** Loads those of the account `login`, unless that was done just now. */
    suspend fun show(login: String) {
        if (this.login != login) {
            loading?.cancel()
            loading = null
            this.login = login
            live = null
            all = null
            failed = false
            loaded = 0
            allLoaded = 0
        }
        val now = SystemClock.elapsedRealtime()
        if (loaded > 0 && now - loaded < 60_000) return
        // Who is followed changes less often than who is live.
        load(everyone = allLoaded == 0L || now - allLoaded > 600_000)
    }

    suspend fun load(everyone: Boolean = true) {
        var running = loading?.takeIf { it.isActive }
        if (running != null && everyone && !loadingAll) {
            // It would leave out who was followed since. The new one has all it has.
            running.cancel()
            running = null
        }
        val job = running ?: scope.launch {
            val every = async { if (everyone) orNull { client.allFollows() } else null }
            val some = orNull { client.liveFollows() }
            // Shown at once: the others may take longer.
            if (some != null) live = some
            val found = every.await()
            val now = SystemClock.elapsedRealtime()
            if (found != null) {
                all = found
                allLoaded = now
            }
            failed = some == null || everyone && found == null
            loaded = if (failed) 0 else now
        }.also {
            loading = it
            loadingAll = everyone
        }
        job.join()
    }
}

/** What to show channels for, and what Twitch found for it. */
private class ChannelSearch {
    /** What was typed, once there is a short pause. */
    var query by mutableStateOf("")
        private set
    var found by mutableStateOf(emptyList<ChannelSuggestion>())
        private set

    /** To load more of them, if there are more. */
    var next by mutableStateOf<String?>(null)
        private set
    var moreFailed by mutableStateOf(false)
        private set

    /** To be cancelled when something else is typed. */
    suspend fun show(text: String, searches: Boolean) {
        if (text.isEmpty()) {
            query = ""
            return take(null)
        }
        delay(120)
        query = text
        // A link needs no search, and one letter fits too much.
        if (!searches || text.length < 2 || '/' in text) return take(null)
        delay(180)
        take(orNull { client.searchChannels(text, null) })
    }

    private fun take(new: FoundChannels?) {
        found = new?.channels.orEmpty()
        next = new?.next
        moreFailed = false
    }

    suspend fun loadMore() {
        val next = next ?: return
        val before = found
        moreFailed = false
        val more = orNull { client.searchChannels(query, next) }
        // Something else was found meanwhile.
        if (found !== before) return
        if (more == null) {
            moreFailed = true
            return
        }
        val known = before.map { it.login }.toSet()
        found = before + more.channels.filter { it.login !in known }
        this.next = more.next
    }
}

/** The channels that were last opened from a search, the latest first. */
private object Recent {
    private var saved by Kept("searched", "")
    val logins get() = saved.split('\n').filter { it.isNotEmpty() }

    fun add(login: String) {
        saved = (listOf(login) + logins.filter { it != login }).take(5).joinToString("\n")
    }

    fun remove(login: String) {
        saved = logins.filter { it != login }.joinToString("\n")
    }

    fun clear() {
        saved = ""
    }
}

private suspend fun <T> orNull(load: suspend () -> T): T? = try {
    load()
} catch (_: FollowsException) {
    null
}

/**
 * Opens a channel by its name, one of those a search finds, or one of the
 * followed ones.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun OpenChannelScreen(close: () -> Unit) {
    BackHandler(onBack = close)
    var text by remember { mutableStateOf("") }
    var refused by remember { mutableStateOf(false) }
    val name = text.trim()
    val login = AccountModel.login
    val search = remember { ChannelSearch() }

    fun open(name: String, searched: Boolean) {
        if (name.isEmpty()) return
        try {
            // The name of the channel, also when a link was typed.
            val opened = Tabs.open(name)
            if (searched) Recent.add(opened)
            close()
        } catch (_: OpenException) {
            refused = true
        }
    }

    LaunchedEffect(login) { if (login != null) Follows.show(login) }
    LaunchedEffect(name, login) { search.show(name, searches = login != null) }

    Column(Modifier.fillMaxSize()) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            TextField(
                value = text,
                onValueChange = { text = it },
                modifier = Modifier.weight(1f).padding(start = 8.dp, top = 8.dp, bottom = 8.dp),
                placeholder = { Text("Search channels") },
                singleLine = true,
                shape = RoundedCornerShape(24.dp),
                colors = TextFieldDefaults.colors(
                    focusedContainerColor = colors.field,
                    unfocusedContainerColor = colors.field,
                    focusedIndicatorColor = Color.Transparent,
                    unfocusedIndicatorColor = Color.Transparent,
                ),
                keyboardOptions = KeyboardOptions(
                    capitalization = KeyboardCapitalization.None,
                    autoCorrectEnabled = false,
                    imeAction = ImeAction.Go,
                ),
                keyboardActions = KeyboardActions(onGo = { open(name, searched = true) }),
            )
            IconButton(onClick = close) { Icon(painterResource(R.drawable.close), "Close") }
        }
        var refreshes by remember { mutableStateOf(false) }
        val scope = rememberCoroutineScope()
        if (login == null) {
            Channels(null, search, ::open)
        } else {
            PullToRefreshBox(refreshes, onRefresh = {
                refreshes = true
                scope.launch {
                    Follows.load()
                    refreshes = false
                }
            }) { Channels(login, search, ::open) }
        }
    }
    if (refused) Notice("That is not the name of a Twitch channel.") { refused = false }
}

@Composable
private fun Channels(login: String?, search: ChannelSearch, open: (name: String, searched: Boolean) -> Unit) {
    val query = search.query
    val searched = query.isNotEmpty()
    fun fits(login: String, shown: String) =
        !searched || login.contains(query, ignoreCase = true) || shown.contains(query, ignoreCase = true)

    val areLive = Follows.live.orEmpty().map { it.login }.toSet()
    val live = if (login == null) emptyList() else Follows.live.orEmpty().filter { fits(it.login, it.name) }
    val others = if (login == null) {
        emptyList()
    } else {
        Follows.all.orEmpty().filter { it.login !in areLive && fits(it.login, it.name) }
    }
    // Without repeating a channel.
    val shown = (live.map { it.login } + others.map { it.login }).toSet()
    val found = if (searched) search.found.filter { it.login !in shown } else emptyList()
    val next = search.next.takeIf { searched }
    val scope = rememberCoroutineScope()
    // The keyboard closes to show what it covers.
    val keyboard = LocalSoftwareKeyboardController.current
    val scroller = rememberLazyListState()
    LaunchedEffect(scroller.isScrollInProgress) { if (scroller.isScrollInProgress) keyboard?.hide() }

    LazyColumn(Modifier.fillMaxSize(), scroller) {
        if (searched) {
            item { Text("Open $query", Modifier.fillMaxWidth().clickable { open(query, true) }.padding(16.dp), maxLines = 1) }
        } else if (Recent.logins.isNotEmpty()) {
            item { RecentSearches { open(it, true) } }
        }
        if (live.isNotEmpty()) {
            item { Heading("Live channels you follow") }
            items(live, key = { "live " + it.login }) { channel -> Live(channel) { open(channel.login, searched) } }
        }
        if (others.isNotEmpty()) {
            // Without the live ones, if it is known who they are.
            item { Heading(if (Follows.live == null) "Channels you follow" else "Offline channels you follow") }
            items(others, key = { "followed " + it.login }) { channel ->
                Plain(channel.name, channel.picture) { open(channel.login, searched) }
            }
        }
        if (login != null && Follows.failed && shown.isNotEmpty()) {
            item {
                Text(
                    "The list could not be updated. Pull down to try again.", Modifier.padding(16.dp),
                    color = colors.muted, fontSize = 13.sp,
                )
            }
        }
        if (found.isNotEmpty() || next != null) {
            item { Heading("Channels") }
            items(found, key = { "found " + it.login }) { channel -> Found(channel) { open(channel.login, true) } }
        }
        if (next != null) {
            item {
                if (search.moreFailed) {
                    TextButton(onClick = { scope.launch { search.loadMore() } }, Modifier.padding(horizontal = 8.dp)) {
                        Text("Load more")
                    }
                } else {
                    // Once it is scrolled to.
                    LaunchedEffect(next) { search.loadMore() }
                    Box(Modifier.fillMaxWidth().padding(16.dp), contentAlignment = Alignment.Center) {
                        CircularProgressIndicator()
                    }
                }
            }
        }
        val hasNoFollows = login == null || Follows.live.isNullOrEmpty() && Follows.all.isNullOrEmpty()
        if (!searched && hasNoFollows) {
            item { State(login) { scope.launch { Follows.load() } } }
        }
    }
}

@Composable
private fun RecentSearches(open: (String) -> Unit) {
    Column {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Box(Modifier.weight(1f)) { Heading("Recent searches") }
            TextButton(onClick = Recent::clear, Modifier.padding(end = 8.dp)) { Text("Clear", fontSize = 13.sp) }
        }
        LazyRow(
            contentPadding = PaddingValues(horizontal = 16.dp), horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            items(Recent.logins, key = { it }) { login ->
                var menu by remember { mutableStateOf(false) }
                Box {
                    Text(
                        login,
                        Modifier.clip(CircleShape).background(colors.field)
                            .combinedClickable(onLongClickLabel = "Remove", onLongClick = { menu = true }) { open(login) }
                            .padding(horizontal = 12.dp, vertical = 8.dp),
                        fontSize = 14.sp,
                    )
                    DropdownMenu(menu, { menu = false }, containerColor = colors.popup) {
                        DropdownMenuItem(
                            text = { Text("Remove") },
                            leadingIcon = { Icon(painterResource(R.drawable.delete), null, Modifier.size(20.dp)) },
                            onClick = {
                                menu = false
                                Recent.remove(login)
                            },
                        )
                    }
                }
            }
        }
    }
}

/** What is shown while there are no channels. */
@Composable
private fun State(login: String?, retry: () -> Unit) {
    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        when {
            login == null -> Empty("Sign in to see the channels you follow.", icon = R.drawable.follow) {
                Button(onClick = SignInModel::start) { Text("Sign in to Twitch") }
            }
            Follows.failed -> Empty("The channels you follow could not be loaded.") {
                Button(onClick = retry) { Text("Try again") }
            }
            Follows.all != null -> Empty("You do not follow any channels.", icon = R.drawable.follow)
            else -> CircularProgressIndicator(Modifier.padding(24.dp))
        }
    }
}

@Composable
private fun Heading(text: String) {
    Text(text, Modifier.padding(start = 16.dp, top = 12.dp, bottom = 4.dp), color = colors.muted, fontSize = 13.sp)
}

@Composable
private fun Live(channel: LiveChannel, open: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = open).padding(horizontal = 16.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        RemoteImage(channel.picture, Modifier.size(112.dp, 63.dp).clip(RoundedCornerShape(6.dp)), changes = true)
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Name(channel.name, Modifier.weight(1f))
                Box(Modifier.size(6.dp).clip(CircleShape).background(colors.red))
                Spacer(Modifier.size(4.dp))
                val viewers = remember(channel.viewers) { compact(channel.viewers.toLong()) }
                Text(viewers, color = colors.muted, fontSize = 12.sp)
            }
            Text(channel.title, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (channel.game.isNotEmpty()) {
                Text(channel.game, color = colors.muted, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
private fun Found(channel: ChannelSuggestion, open: () -> Unit) =
    Plain(channel.name, channel.picture, game = if (channel.live) channel.game else "", live = channel.live, open = open)

@Composable
private fun Plain(name: String, picture: String, game: String = "", live: Boolean = false, open: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = open).padding(horizontal = 16.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        RemoteImage(picture, Modifier.size(36.dp).clip(CircleShape))
        Column(Modifier.weight(1f)) {
            Name(name)
            if (game.isNotEmpty()) Text(game, color = colors.muted, fontSize = 12.sp, maxLines = 1)
        }
        if (live) Box(Modifier.size(6.dp).clip(CircleShape).background(colors.red))
    }
}

@Composable
private fun Name(name: String, modifier: Modifier = Modifier) {
    Text(name, modifier, fontWeight = FontWeight.SemiBold, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
}

/** Twitch makes a new picture of a stream every five minutes. */
private const val PICTURE_MILLIS = 300_000L

/** `expires` is when to load it again, in the time since the phone was started. */
private class RemotePicture(val image: Bitmap, val expires: Long)

private val pictures = object : LruCache<String, RemotePicture>(8 * 1024 * 1024) {
    override fun sizeOf(key: String, value: RemotePicture) = value.image.allocationByteCount
}

private fun load(address: String, changes: Boolean): RemotePicture? = runCatching {
    val connection = URL(address).openConnection()
    val image = connection.getInputStream().use(BitmapFactory::decodeStream) ?: return null
    if (!changes) return RemotePicture(image, Long.MAX_VALUE)
    // Twitch's servers keep it for a while too, and say how much of that is left.
    val left = if (connection.expiration > 0 && connection.date > 0) connection.expiration - connection.date else PICTURE_MILLIS
    RemotePicture(image, SystemClock.elapsedRealtime() + left.coerceIn(0, PICTURE_MILLIS))
}.getOrNull()

/**
 * The picture of a channel, or a recent one of its stream, which `changes`. That
 * is looked at again when the list is loaded, and the old one stays until then.
 */
@Composable
private fun RemoteImage(address: String, modifier: Modifier, changes: Boolean = false) {
    val image by produceState(pictures.get(address)?.image, address, if (changes) Follows.loaded else 0L) {
        val kept = pictures.get(address)
        if (address.isEmpty() || kept != null && SystemClock.elapsedRealtime() < kept.expires) return@produceState
        val new = withContext(Dispatchers.IO) { load(address, changes) } ?: return@produceState
        pictures.put(address, new)
        value = new.image
    }
    Box(modifier.background(colors.field)) {
        image?.let { Image(it.asImageBitmap(), null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop) }
    }
}
