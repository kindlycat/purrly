package com.purrly.app

import android.animation.ValueAnimator
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.graphics.drawable.AnimatedImageDrawable
import android.graphics.drawable.Drawable
import android.webkit.MimeTypeMap
import android.widget.ImageView
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.PointerInputScope
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.purrly_ffi.LinkPreview
import uniffi.purrly_ffi.PreviewException
import java.io.File
import kotlin.math.max
import kotlin.math.min

/** An image on the whole screen, over everything else. */
object ImageViewer {
    /** The image that `url` leads to, which is in `file` if it was loaded before. */
    class Viewed(val url: String, val file: String?)

    var shown by mutableStateOf<Viewed?>(null)
        private set

    fun show(url: String, file: String? = null) {
        shown = Viewed(url, file)
    }

    fun close() {
        shown = null
    }
}

/** A pinch or a double tap zooms, and dragging it down closes it. */
@Composable
fun ImageViewerScreen(image: ImageViewer.Viewed) {
    BackHandler(onBack = ImageViewer::close)
    val context = LocalContext.current
    var file by remember(image) { mutableStateOf(image.file) }
    var picture by remember(image) { mutableStateOf<Drawable?>(null) }
    var problem by remember(image) { mutableStateOf<String?>(null) }
    // How far it was dragged down.
    var way by remember(image) { mutableFloatStateOf(0f) }
    LaunchedEffect(image) {
        if (file == null) {
            // Asked for by hand, so the limit for previews does not count.
            try {
                when (val preview = client.preview(image.url, 100u)) {
                    is LinkPreview.Image -> file = preview.file
                    is LinkPreview.TooLarge -> problem = "The image is too large"
                    else -> problem = "There is no image that can be shown"
                }
            } catch (_: PreviewException) {
                problem = "The image could not be loaded"
            }
        }
        val found = file ?: return@LaunchedEffect
        picture = withContext(Dispatchers.Default) { decode(found) }
        if (picture == null) problem = "The image could not be read"
    }
    Box(Modifier.fillMaxSize()) {
        Box(
            Modifier.fillMaxSize().graphicsLayer { alpha = max(0.2f, 1 - way / 400.dp.toPx()) }.background(Color.Black),
        )
        val found = picture
        if (found != null) {
            Zoomed(found, way, { way = it })
        } else {
            // Nothing below it is to be touched.
            Box(Modifier.fillMaxSize().pointerInput(Unit) { detectTapGestures {} }, contentAlignment = Alignment.Center) {
                val text = problem
                if (text == null) {
                    CircularProgressIndicator(color = Color.White)
                } else {
                    Text(text, Modifier.padding(32.dp), color = Color.White, textAlign = TextAlign.Center)
                }
            }
        }
        Row(
            Modifier.align(Alignment.TopEnd).safeDrawingPadding().padding(8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Button(R.drawable.open, "Open in the browser") { openLink(context, image.url) }
            if (found != null) Button(R.drawable.share, "Share") { file?.let { share(context, it) } }
            Button(R.drawable.close, "Close", ImageViewer::close)
        }
    }
}

@Composable
private fun Button(icon: Int, label: String, run: () -> Unit) {
    // To be seen on a white image.
    IconButton(onClick = run, Modifier.background(Color.Black.copy(alpha = 0.5f), CircleShape)) {
        Icon(painterResource(icon), label, tint = Color.White)
    }
}

@Composable
private fun Zoomed(picture: Drawable, way: Float, drag: (Float) -> Unit) {
    var scale by remember(picture) { mutableFloatStateOf(1f) }
    var moved by remember(picture) { mutableStateOf(Offset.Zero) }
    val scope = rememberCoroutineScope()
    AndroidView(
        modifier = Modifier.fillMaxSize()
            .pointerInput(picture) {
                detectTapGestures(onDoubleTap = { at ->
                    if (scale > 1.01f) {
                        scale = 1f
                        moved = Offset.Zero
                    } else {
                        scale = 2.5f
                        moved = kept((Offset(size.width / 2f, size.height / 2f) - at) * scale, scale, picture)
                    }
                })
            }
            .pointerInput(picture) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    // How far down it was dragged, once it is clear that it is not zoomed.
                    var down = 0f
                    val began = System.nanoTime()
                    var pinched = false
                    do {
                        val event = awaitPointerEvent()
                        val zoom = event.calculateZoom()
                        val pan = event.calculatePan()
                        if (event.changes.count { it.pressed } > 1) pinched = true
                        if (scale > 1.01f || pinched) {
                            val new = (scale * zoom).coerceIn(1f, largest(picture))
                            val middle = Offset(size.width / 2f, size.height / 2f)
                            val from = event.calculateCentroid(useCurrent = false).let { if (it.x.isNaN()) middle else it } - middle
                            moved = kept((moved - from) * (new / scale) + from + pan, new, picture)
                            scale = new
                        } else {
                            down = max(0f, down + pan.y)
                            if (down > viewConfiguration.touchSlop) drag(down)
                        }
                        event.changes.forEach { if (it.positionChanged()) it.consume() }
                    } while (event.changes.any { it.pressed })
                    val quick = System.nanoTime() - began < 250_000_000 && down > 50.dp.toPx()
                    if (down > 120.dp.toPx() || quick) {
                        ImageViewer.close()
                    } else if (down > 0) {
                        scope.launch { Animatable(down).animateTo(0f) { drag(value) } }
                    }
                }
            }
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
                translationX = moved.x
                translationY = moved.y + way
            },
        factory = { ImageView(it).apply { contentDescription = "Image" } },
        update = {
            it.setImageDrawable(picture)
            // Only one frame at a time is in memory: an image may have hundreds.
            if (picture is AnimatedImageDrawable && ValueAnimator.areAnimatorsEnabled()) picture.start()
        },
    )
}

/** How much smaller or larger the picture is shown than it is. */
private fun PointerInputScope.fit(picture: Drawable) = min(
    size.width.toFloat() / max(1, picture.intrinsicWidth), size.height.toFloat() / max(1, picture.intrinsicHeight),
)

/** At least until its pixels can be seen. */
private fun PointerInputScope.largest(picture: Drawable) = max(4f, 2 / fit(picture))

/** `moved`, but not so far that there is room beside the picture. */
private fun PointerInputScope.kept(moved: Offset, scale: Float, picture: Drawable): Offset {
    val fit = fit(picture) * scale
    val across = max(0f, (picture.intrinsicWidth * fit - size.width) / 2)
    val up = max(0f, (picture.intrinsicHeight * fit - size.height) / 2)
    return Offset(moved.x.coerceIn(-across, across), moved.y.coerceIn(-up, up))
}

/** No larger than what can be drawn. */
private fun decode(file: String): Drawable? = runCatching {
    ImageDecoder.decodeDrawable(ImageDecoder.createSource(File(file))) { decoder, info, _ ->
        val largest = max(info.size.width, info.size.height)
        if (largest > 4096) decoder.setTargetSampleSize((largest + 4095) / 4096)
    }
}.getOrNull()

private fun share(context: Context, file: String) {
    val type = BitmapFactory.Options().apply {
        inJustDecodeBounds = true
        BitmapFactory.decodeFile(file, this)
    }.outMimeType ?: return
    // Other apps go by the name of a file.
    val ending = MimeTypeMap.getSingleton().getExtensionFromMimeType(type) ?: "png"
    runCatching {
        val copy = File(context.cacheDir, "shared/image.$ending")
        File(file).copyTo(copy, overwrite = true)
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", copy)
        val intent = Intent(Intent.ACTION_SEND).setType(type).putExtra(Intent.EXTRA_STREAM, uri)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        // For its picture in the list of apps.
        intent.clipData = ClipData.newRawUri(null, uri)
        context.startActivity(Intent.createChooser(intent, null))
    }
}
