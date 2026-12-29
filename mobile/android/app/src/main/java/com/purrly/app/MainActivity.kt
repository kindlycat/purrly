package com.purrly.app

import android.app.PictureInPictureParams
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.util.Rational
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.core.view.WindowCompat
import androidx.lifecycle.Lifecycle

class MainActivity : ComponentActivity() {
    // Naming an object makes it.
    @Suppress("UNUSED_EXPRESSION")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Not the one of the activity, which sets the bars again when the phone is turned.
        WindowCompat.enableEdgeToEdge(window)
        // The bar at the bottom has the colour of the message field's row.
        window.isNavigationBarContrastEnforced = false
        followMode(resources.configuration)
        // Made before the screens are, which read their state.
        AccountModel
        SignInModel
        Screen
        Tabs
        current = this
        if (packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)) StreamWindow.shrink = ::shrink
        SignInModel.open = { TwitchPage.show(this, it, signsIn = true) }
        SignInModel.close = ::closeTab
        setContent { App() }
    }

    override fun onDestroy() {
        super.onDestroy()
        // Another one may have been opened before this is told.
        if (isFinishing && current === this) {
            current = null
            StreamWindow.shrink = null
            SignInModel.open = null
            SignInModel.close = null
        }
    }

    /** Also closes what is over the app. */
    private fun closeTab() {
        val flags = Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP
        startActivity(Intent(this, MainActivity::class.java).addFlags(flags))
    }

    override fun onResume() {
        super.onResume()
        Tabs.cameBack()
    }

    private fun picture() = PictureInPictureParams.Builder().setAspectRatio(Rational(16, 9))

    /** Puts the stream into a small window over other apps. */
    private fun shrink() {
        // The user may have forbidden it.
        runCatching { enterPictureInPictureMode(picture().build()) }
    }

    /** Lets the system do so when the user leaves the app while the stream plays. */
    fun shrinkWhenLeft(wanted: Boolean, place: Rect) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S || StreamWindow.shrink == null) return
        runCatching { setPictureInPictureParams(picture().setAutoEnterEnabled(wanted).setSourceRectHint(place).build()) }
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S && StreamWindow.plays) StreamWindow.shrink?.invoke()
    }

    override fun onPictureInPictureModeChanged(isInPictureInPictureMode: Boolean, newConfig: Configuration) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        StreamWindow.isSmall = isInPictureInPictureMode
        // It was closed, not made large again.
        if (!isInPictureInPictureMode && lifecycle.currentState == Lifecycle.State.CREATED) StreamWindow.pause()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        followMode(newConfig)
    }

    private companion object {
        /** The one that the callbacks lead to. */
        var current: MainActivity? = null
    }
}
