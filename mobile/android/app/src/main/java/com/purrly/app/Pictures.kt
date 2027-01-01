package com.purrly.app

import android.animation.ValueAnimator
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.ImageDecoder
import android.graphics.Paint
import android.graphics.RectF
import android.os.SystemClock
import android.util.LruCache
import android.view.View
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.findViewTreeLifecycleOwner
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.purrly_ffi.decodeImage
import java.io.File
import java.lang.ref.WeakReference
import java.nio.ByteBuffer
import kotlin.math.max
import kotlin.math.min

/** The decoded frames of an emote or badge. */
class Picture(
    private val frames: List<Bitmap>,
    private val ends: LongArray,
    /** Whether these are all frames, and not only the start of the animation. */
    val isWhole: Boolean = true,
) {
    val isAnimated get() = frames.size > 1
    val width get() = frames[0].width
    val height get() = frames[0].height
    val bytes get() = frames.sumOf { it.allocationByteCount }

    /** Which frame to show. All that show the same picture show the same one. */
    fun frameAt(time: Long): Int {
        if (!isAnimated) return 0
        val found = ends.binarySearch(time % max(1, ends.last()) + 1)
        return min(if (found >= 0) found else -found - 1, frames.size - 1)
    }

    fun frame(index: Int): Bitmap = frames[index]
}

/** The time between two looks at whether emotes have moved on. */
private const val STEP_MILLIS = 33L

/** Calls `step` whenever emotes may have moved on, while the app is on the screen. */
suspend fun LifecycleOwner.animate(step: (now: Long) -> Unit) = repeatOnLifecycle(Lifecycle.State.STARTED) {
    while (true) {
        step(Pictures.now)
        delay(STEP_MILLIS)
    }
}

/** Calls `loaded` when a picture arrived, and `step` as `animate` does, while the view is in use. */
fun View.followPictures(loaded: () -> Unit = {}, step: (now: Long) -> Unit) {
    addOnAttachStateChangeListener(object : View.OnAttachStateChangeListener {
        private var job: Job? = null

        override fun onViewAttachedToWindow(view: View) {
            Pictures.listeners.add(loaded)
            val owner = view.findViewTreeLifecycleOwner() ?: return
            job = owner.lifecycleScope.launch { owner.animate(step) }
        }

        override fun onViewDetachedFromWindow(view: View) {
            Pictures.listeners.remove(loaded)
            job?.cancel()
        }
    })
}

/** Draws `bitmap` as large as it fits into `room`. */
fun Canvas.drawWithin(bitmap: Bitmap, room: RectF, paint: Paint) {
    val scale = min(room.width() / bitmap.width, room.height() / bitmap.height)
    val width = bitmap.width * scale
    val height = bitmap.height * scale
    val left = room.centerX() - width / 2
    val top = room.centerY() - height / 2
    drawBitmap(bitmap, null, RectF(left, top, left + width, top + height), paint)
}

/**
 * The pictures in use, each decoded once for all places that show it. Only used
 * on the main thread.
 */
object Pictures {
    /** Called when a picture arrived, or turned out to be missing. */
    val listeners = mutableSetOf<() -> Unit>()

    /** In pixels; to be set before the first picture. */
    var height = 96

    // What is on the screen is kept by its views in any case, see `shown`.
    private val cache = object : LruCache<String, Picture>(48 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Picture) = value.bytes
    }

    /** Those that some view still has, also when there is no room for them in the cache. */
    private val shown = HashMap<String, WeakReference<Picture>>()
    private val loading = mutableSetOf<String>()

    /** The starts of animations, shown until all of them is there. */
    private val openings = object : LruCache<String, Picture>(32 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Picture) = value.bytes
    }

    /** Those whose start is to be decoded first. */
    private val startsFirst = mutableSetOf<String>()

    /** Not asked for again: there is none, or it can't be read. */
    private val missing = mutableSetOf<String>()
    private val scope = MainScope()

    /**
     * What is still to be decoded, a few at a time. The latest comes first: it is
     * in view, while others may have been scrolled past.
     */
    private val waiting = ArrayDeque<suspend () -> Unit>()

    /** The starts of animations, which take little time and go before all else. */
    private val waitingStarts = ArrayDeque<suspend () -> Unit>()
    private var decoding = 0

    /** How many at once: some cores are left for the rest of the app. */
    private val decoders = min(4, max(2, Runtime.getRuntime().availableProcessors() - 2))

    /**
     * The time that decides which frame is shown. It stands still when nothing
     * should move, which is also so while the phone saves its battery.
     */
    val now
        get() = if (PreferencesModel.values.animatesEmotes && ValueAnimator.areAnimatorsEnabled()) {
            SystemClock.uptimeMillis()
        } else {
            0L
        }

    /** The picture at `url` if it is there. Otherwise it is loaded, if `loads`. */
    fun picture(url: String, effects: UInt = 0u, loads: Boolean = true): Picture? {
        val key = key(url, effects)
        (cache.get(key) ?: shown[key]?.get())?.let { return it }
        if (loads && key !in missing && loading.add(key)) load(url, effects)
        return null
    }

    /**
     * Like `picture`, but while all of an animation is not there yet, its start
     * is, which takes much less time to decode.
     */
    fun startOrPicture(url: String, effects: UInt = 0u): Picture? {
        picture(url, effects)?.let { return it }
        // Effects are only drawn into all of it.
        if (effects != 0u) return null
        // The loading does not begin before this returns.
        startsFirst.add(url)
        return openings.get(url)
    }

    fun isMissing(url: String, effects: UInt = 0u) = key(url, effects) in missing

    /** What could not be loaded may be there now. */
    fun tryMissingAgain() {
        missing.clear()
        tell()
    }

    fun tell() = listeners.toList().forEach { it() }

    private fun key(url: String, effects: UInt) = if (effects == 0u) url else "$effects $url"

    private fun load(url: String, effects: UInt) {
        scope.launch {
            val key = key(url, effects)
            val file = client.image(url)
            var picture: Picture? = null
            if (file != null) {
                Stills.arrived(url, file)
                if (key in startsFirst && openings.get(key) == null) {
                    val start = inTurn(waitingStarts) { decode(file, effects, START_MILLIS) }
                    if (start?.isWhole == true) {
                        picture = start
                    } else if (start != null) {
                        openings.put(key, start)
                        tell()
                    }
                }
                if (picture == null) picture = inTurn(waiting) { decode(file, effects) }
            }
            startsFirst.remove(key)
            loading.remove(key)
            if (picture == null) missing.add(key) else keep(key, picture)
            tell()
        }
    }

    private fun keep(key: String, picture: Picture) {
        cache.put(key, picture)
        shown.values.removeAll { it.get() == null }
        shown[key] = WeakReference(picture)
    }

    /** Runs `work` in the background once it is its turn. */
    private suspend fun inTurn(queue: ArrayDeque<suspend () -> Unit>, work: () -> Picture?): Picture? {
        val done = CompletableDeferred<Picture?>()
        queue.addLast { done.complete(withContext(Dispatchers.Default) { work() }) }
        decodeNext()
        return done.await()
    }

    private fun decodeNext() {
        while (decoding < decoders) {
            val next = waitingStarts.removeLastOrNull() ?: waiting.removeLastOrNull() ?: return
            decoding++
            scope.launch {
                next()
                decoding--
                decodeNext()
            }
        }
    }

    /** Only the first `length` milliseconds of an animation, or all of it with 0. */
    private fun decode(file: String, effects: UInt, length: UInt = 0u): Picture? {
        val image = decodeImage(file, height.toUInt(), effects, length) ?: return null
        var time = 0L
        val ends = LongArray(image.frames.size)
        val frames = image.frames.mapIndexed { index, frame ->
            time += frame.millis.toLong()
            ends[index] = time
            Bitmap.createBitmap(image.width.toInt(), image.height.toInt(), Bitmap.Config.ARGB_8888)
                .apply { copyPixelsFromBuffer(ByteBuffer.wrap(frame.pixels)) }
        }
        return Picture(frames, ends, isWhole = !image.cut)
    }
}

/** How much of an animation is shown before all of it is there. */
private const val START_MILLIS = 700u

/** How many first frames are downloaded at once. As many as the core lets through. */
private const val FETCHES = 12

/**
 * The first frames of the emotes that the panel lists, a bit smaller. They are
 * shown until the rest is decoded, so that nothing is blank while scrolling. Only
 * used on the main thread.
 */
object Stills {
    // About 1,500 emotes.
    private val cache = object : LruCache<String, Bitmap>(32 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Bitmap) = value.allocationByteCount
    }
    private val scope = MainScope()
    private var loading: Job? = null

    /** The emotes in view. */
    private var shown = emptyList<String>()

    /** Those listed that were not downloaded, in this order. */
    private val missing = ArrayDeque<String>()

    /** Those whose first frame was asked for by itself since the list was shown. */
    private val fetched = mutableSetOf<String>()

    /** How many of these are being downloaded. */
    private var fetching = 0

    /** Those that the last load was for: only so many are decoded. */
    private var covered = emptySet<String>()

    /** What the open panel lists, and what to call when some of it is there. */
    private var listed = emptySet<String>()
    private var ready: () -> Unit = {}

    fun still(url: String): Bitmap? = cache.get(url)

    /**
     * Decodes those of `urls` that are downloaded, downloads only the first frames
     * of the others, a few at a time, and stops with others that it was asked for
     * before. Calls `ready` each time some are there.
     */
    fun load(urls: List<String>, ready: () -> Unit) {
        this.ready = ready
        // Such as what a search finds, one letter after the other.
        if (covered.containsAll(urls)) return
        covered = urls.take(1500).toSet()
        loading?.cancel()
        listed = urls.toSet()
        fetched.clear()
        missing.clear()
        val absent = covered.filter { still(it) == null }
        if (absent.isEmpty()) return
        loading = scope.launch {
            val files = withContext(Dispatchers.IO) { client.savedImages(absent) }
            missing.addAll(absent.filterIndexed { index, _ -> files[index] == null })
            fetchNext()
            val found = absent.zip(files).mapNotNull { (url, file) -> file?.let { url to it } }
            val rest = ArrayDeque(found.chunked(24))
            repeat(3) {
                launch {
                    while (true) {
                        val batch = rest.removeFirstOrNull() ?: break
                        val decoded = withContext(Dispatchers.Default) {
                            batch.map { (url, file) -> url to decode(file) }
                        }
                        for ((url, still) in decoded) if (still != null) cache.put(url, still)
                        ready()
                    }
                }
            }
        }
    }

    /**
     * For an emote that was not downloaded before: its first frame need not wait
     * for the rest either.
     */
    fun arrived(url: String, file: String) {
        if (url !in listed || still(url) != null) return
        scope.launch {
            cache.put(url, withContext(Dispatchers.Default) { decode(file) } ?: return@launch)
            ready()
        }
    }

    /** Tells which emotes are in view now: they go before the others. */
    fun shows(urls: List<String>) {
        shown = urls
        fetchNext()
    }

    private fun fetchNext() {
        while (fetching < FETCHES) {
            val url = shown.firstOrNull(::wants) ?: nextMissing() ?: return
            fetched.add(url)
            fetching++
            scope.launch {
                val file = client.stillImage(url)
                fetching--
                if (file != null) arrived(url, file)
                fetchNext()
            }
        }
    }

    private fun wants(url: String) = url in listed && url !in fetched && still(url) == null

    private fun nextMissing(): String? {
        while (true) {
            val url = missing.removeFirstOrNull() ?: return null
            if (wants(url)) return url
        }
    }

    /** When the panel closes. What is decoded is kept for the next time. */
    fun stop() {
        loading?.cancel()
        covered = emptySet()
        listed = emptySet()
        shown = emptyList()
        missing.clear()
        ready = {}
    }

    private fun decode(file: String): Bitmap? = runCatching {
        ImageDecoder.decodeBitmap(ImageDecoder.createSource(File(file))) { decoder, info, _ ->
            // For so many small ones, bitmaps of the graphics memory take several times as long.
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            val scale = 72f / max(info.size.width, info.size.height)
            if (scale < 1) {
                decoder.setTargetSize(
                    max(1, (info.size.width * scale).toInt()), max(1, (info.size.height * scale).toInt()),
                )
            }
        }
    }.getOrNull()
}
