package com.purrly.app

import android.app.Application
import android.content.Context
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import uniffi.purrly_ffi.Client
import java.io.File

/** The core, which the whole app shares. */
lateinit var client: Client
    private set

lateinit var appContext: Context
    private set

/** Whether the app is on the screen. */
val isInFront get() = ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)

class PurrlyApp : Application() {
    override fun onCreate() {
        super.onCreate()
        appContext = this
        // Higher than emotes are shown, for large text.
        Pictures.height = (32 * resources.displayMetrics.density).toInt()
        val options = Preferences.saved().options
        val folder = File(filesDir, "purrly").path
        val cache = File(cacheDir, "purrly").path
        client = Client(folder, cache, Keystore(this), options)
        ProcessLifecycleOwner.get().lifecycle.addObserver(object : DefaultLifecycleObserver {
            private var wasAway = false

            override fun onStop(owner: LifecycleOwner) {
                wasAway = true
            }

            // The system may have ended connections meanwhile.
            override fun onStart(owner: LifecycleOwner) {
                if (wasAway) client.cameToForeground()
                wasAway = false
            }
        })
    }
}
