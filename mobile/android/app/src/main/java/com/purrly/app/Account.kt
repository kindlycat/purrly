package com.purrly.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Handler
import android.os.Looper
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.purrly_ffi.AccountKeeper
import uniffi.purrly_ffi.AccountState
import uniffi.purrly_ffi.CodeSignIn
import uniffi.purrly_ffi.SignIn
import uniffi.purrly_ffi.SignInException

/**
 * Keeps the account on this phone, encrypted with a key that does not leave the
 * system's keystore.
 */
class Keystore(context: Context) : AccountKeeper {
    private val saved = context.getSharedPreferences("account", Context.MODE_PRIVATE)

    override fun load(): String? = runCatching {
        val bytes = Base64.decode(saved.getString(ITEM, null) ?: return null, Base64.NO_WRAP)
        val cipher = Cipher.getInstance(CIPHER)
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, IV_SIZE))
        String(cipher.doFinal(bytes, IV_SIZE, bytes.size - IV_SIZE))
    }.onFailure { Log.e("purrly", "Keystore, load", it) }.getOrNull()

    override fun save(account: String?) {
        runCatching {
            val edit = saved.edit()
            if (account == null) {
                edit.remove(ITEM)
            } else {
                val cipher = Cipher.getInstance(CIPHER)
                cipher.init(Cipher.ENCRYPT_MODE, key())
                val bytes = cipher.iv + cipher.doFinal(account.toByteArray())
                edit.putString(ITEM, Base64.encodeToString(bytes, Base64.NO_WRAP))
            }
            // Must be done when this returns.
            check(edit.commit()) { "not written" }
        }.onFailure { Log.e("purrly", "Keystore, save", it) }
    }

    override fun changed(account: AccountState) {
        Handler(Looper.getMainLooper()).post { AccountModel.update(account) }
    }

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ITEM, null) as? SecretKey)?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        generator.init(
            KeyGenParameterSpec.Builder(ITEM, purposes)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build(),
        )
        return generator.generateKey()
    }

    private companion object {
        const val ITEM = "twitch"
        const val CIPHER = "AES/GCM/NoPadding"
        const val IV_SIZE = 12
    }
}

/** The account in use, for the screens. Only used on the main thread. */
object AccountModel {
    var state by mutableStateOf(client.account())
        private set

    /** `null` when signed out, or until it is there. */
    var avatar by mutableStateOf<Bitmap?>(null)
        private set

    /** Set when Twitch no longer accepts the sign-in, until the user heard it. */
    var expired by mutableStateOf(false)

    private val scope = MainScope()
    private var loading: Job? = null

    val signedIn get() = state is AccountState.SignedIn
    val login get() = (state as? AccountState.SignedIn)?.login

    init {
        loadAvatar()
    }

    fun update(new: AccountState) {
        if (new == state) return
        state = new
        if (new is AccountState.Expired) expired = true
        loadAvatar()
    }

    private fun loadAvatar() {
        loading?.cancel()
        avatar = null
        if (!signedIn) return
        loading = scope.launch {
            val address = client.accountAvatar() ?: return@launch
            val file = client.image(address) ?: return@launch
            avatar = BitmapFactory.decodeFile(file)
        }
    }
}

/** A sign-in on Twitch's page, in a web view of the app. */
object SignInModel {
    var running by mutableStateOf(false)
        private set
    var failed by mutableStateOf(false)

    /** Opens a page over the app. Set while there is a screen. */
    var open: ((String) -> Unit)? = null

    /** Brings the app back in front of that page. */
    var close: (() -> Unit)? = null

    private var signIn: SignIn? = null
    private val scope = MainScope()

    /** The address of the page that is open for it. Each sign-in has another one. */
    private var page: String? = null

    /** Whether the page at `address` belongs to the sign-in that is going on. */
    fun waitsFor(address: String) = running && address == page

    /** The user closed the page at `address`, maybe to start over since. */
    fun pageClosed(address: String) {
        if (address == page) signIn?.cancel()
    }

    /** Also starts over. */
    fun start() {
        signIn?.cancel()
        val new = client.signIn()
        signIn = new
        page = null
        running = true
        // Twitch leads back to an address that the core answers.
        scope.launch {
            try {
                // At once, so that it listens when the page leads there.
                new.approved()
                close?.invoke()
                new.finish()
            } catch (error: SignInException) {
                if (signIn === new && error !is SignInException.Cancelled) failed = true
            }
            if (signIn === new) running = false
        }
        scope.launch {
            // An earlier one may still have to let go of the address.
            delay(200)
            if (signIn !== new) return@launch
            try {
                val address = new.address()
                page = address
                checkNotNull(open)(address)
            } catch (error: RuntimeException) {
                // There may be no web view.
                Log.e("purrly", "sign-in page", error)
                new.cancel()
                failed = true
            }
        }
    }
}

/**
 * A sign-in with a code that the user enters at twitch.tv/activate, on another
 * device. Only in dev builds, for emulators: Twitch's page often refuses them.
 */
object CodeSignInModel {
    val offered = appContext.packageName.endsWith(".dev")

    var running by mutableStateOf(false)
        private set

    /** `null` until Twitch gave one. */
    var code by mutableStateOf<String?>(null)
        private set
    var failed by mutableStateOf(false)

    private var signIn: CodeSignIn? = null
    private val scope = MainScope()

    fun start() {
        cancel()
        val new = client.signInWithCode()
        signIn = new
        running = true
        scope.launch {
            try {
                val given = new.code()
                if (signIn === new) code = given
                new.finish()
            } catch (error: SignInException) {
                if (signIn === new && error !is SignInException.Cancelled) failed = true
            }
            if (signIn === new) end()
        }
    }

    fun cancel() {
        signIn?.cancel()
        end()
    }

    private fun end() {
        signIn = null
        running = false
        code = null
    }
}
