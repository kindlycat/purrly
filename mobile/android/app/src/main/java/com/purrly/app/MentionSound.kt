package com.purrly.app

import android.media.AudioAttributes
import android.media.SoundPool
import android.os.SystemClock

/**
 * Played when somebody mentions the user where they are not looking. As loud as
 * notifications, so silent when the phone is.
 */
object MentionSound {
    private var last = -2000L
    private val attributes = AudioAttributes.Builder()
        .setUsage(AudioAttributes.USAGE_NOTIFICATION_EVENT)
        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
        .build()
    private val pool = SoundPool.Builder().setAudioAttributes(attributes).build()
    private var loaded = false
    private var waits = false
    private val sound: Int

    init {
        pool.setOnLoadCompleteListener { _, _, status ->
            loaded = status == 0
            if (loaded && waits) start()
            waits = false
        }
        sound = appContext.assets.openFd("pop.wav").use { pool.load(it, 1) }
    }

    fun play() {
        // Not for each of many at once.
        val now = SystemClock.elapsedRealtime()
        if (!PreferencesModel.values.mentionSound || now - last < 2000) return
        last = now
        if (loaded) start() else waits = true
    }

    private fun start() {
        pool.play(sound, 1f, 1f, 1, 0, 1f)
    }
}
