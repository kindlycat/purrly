package com.purrly.app

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.icu.text.CompactDecimalFormat
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.net.toUri
import java.util.Locale

@Composable
fun Question(
    title: String, confirm: String, dismiss: () -> Unit, text: String? = null, cancel: String = "Cancel", run: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(title, fontSize = 18.sp) },
        text = text?.let { { Text(it) } },
        confirmButton = {
            TextButton(onClick = {
                dismiss()
                run()
            }) { Text(confirm) }
        },
        dismissButton = { TextButton(onClick = dismiss) { Text(cancel) } },
    )
}

@Composable
fun Notice(title: String, text: String? = null, dismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(title, fontSize = 18.sp) },
        text = text?.let { { Text(it) } },
        confirmButton = { TextButton(onClick = dismiss) { Text("OK") } },
    )
}

/** Slides in from the bottom. `whole` is for one that is no list. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun Sheet(title: String?, dismiss: () -> Unit, whole: Boolean = false, content: @Composable ColumnScope.() -> Unit) {
    ModalBottomSheet(
        onDismissRequest = dismiss,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = whole),
        containerColor = colors.popup,
        contentColor = colors.text,
    ) {
        if (title != null) {
            Text(
                title,
                Modifier.align(Alignment.CenterHorizontally).padding(bottom = 8.dp),
                fontWeight = FontWeight.SemiBold,
            )
        }
        content()
    }
}

/** Something to choose in a sheet. */
@Composable
fun SheetAction(title: String, icon: Int, color: Color = colors.text, run: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = run).heightIn(min = 52.dp).padding(horizontal = 24.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painterResource(icon), null, Modifier.size(22.dp), tint = color)
        Text(title, color = color)
    }
}

/** What there is to say while there is nothing to show. */
@Composable
fun Empty(text: String, modifier: Modifier = Modifier, icon: Int? = null, action: @Composable () -> Unit = {}) {
    Column(
        modifier.padding(24.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (icon != null) Icon(painterResource(icon), null, Modifier.size(40.dp), tint = colors.muted)
        Text(text, color = colors.muted)
        action()
    }
}

fun compact(count: Long): String = CompactDecimalFormat
    .getInstance(Locale.getDefault(), CompactDecimalFormat.CompactStyle.SHORT)
    .format(count)

fun copy(context: Context, text: String) {
    context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Purrly", text))
}

/** Opens a link in the app that the user has for it. */
fun openLink(context: Context, url: String) {
    val intent = Intent(Intent.ACTION_VIEW, url.toUri()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    // There may be no app for it.
    runCatching { context.startActivity(intent) }
}
