package com.mono.mobile.rn

import android.content.Context
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import com.mono.mobile.Language
import com.mono.mobile.Mono
import com.mono.mobile.ui.LocalTokens
import com.mono.mobile.ui.LoginScreen
import com.mono.mobile.ui.MonoTheme
import com.mono.mobile.ui.SystemBars
import com.mono.mobile.ui.Verification
import com.mono.mobile.ui.VerificationScreen

/** The native screens: signing in, and a platform's verification page, one at a time. */
class ScreenActivity : ComponentActivity() {
    override fun attachBaseContext(base: Context) = super.attachBaseContext(Language.wrap(base))

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        Mono.start(this)
        val provider = intent.getStringExtra(SIGN_IN)
        val url = intent.getStringExtra(VERIFY)
        setContent {
            MonoTheme {
                SystemBars(overLight = !LocalTokens.current.dark)
                var verification by remember { mutableStateOf<Verification?>(null) }
                if (provider != null) LoginScreen(Mono.player, provider, onVerify = { verification = it }, onClose = ::finish)
                verification?.let { current ->
                    VerificationScreen(current.url, onClose = { verification = null }) {
                        verification = null
                        current.onVerified()
                    }
                }
                if (url != null) VerificationScreen(url, onClose = ::finish) {
                    setResult(RESULT_OK)
                    finish()
                }
            }
        }
    }

    companion object {
        const val SIGN_IN = "signIn"
        const val VERIFY = "verify"
    }
}
