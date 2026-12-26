package com.mono.mobile.ui

import android.annotation.SuppressLint
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import com.mono.mobile.R

/** A page of the platform the user has to complete, and what to try again after it. */
class Verification(val url: String, val onVerified: () -> Unit)

@Composable
fun VerifyButton(onClick: () -> Unit) = TextButton(onClick = onClick) { Text(stringResource(R.string.verify)) }

@SuppressLint("SetJavaScriptEnabled")
@Composable
fun VerificationScreen(url: String, onClose: () -> Unit, onDone: () -> Unit) {
    val tokens = LocalTokens.current
    BackHandler(onBack = onClose)
    Column(Modifier.fillMaxSize().background(tokens.canvas).systemBarsPadding()) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(R.drawable.ic_close, stringResource(R.string.collapse), onClose)
            Text(
                stringResource(R.string.verify_title),
                color = tokens.foreground, fontSize = 17.sp, fontWeight = FontWeight.SemiBold,
                modifier = Modifier.weight(1f),
            )
            TextButton(onClick = onDone) { Text(stringResource(R.string.verify_done)) }
        }
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { context ->
                WebView(context).apply {
                    settings.javaScriptEnabled = true
                    settings.domStorageEnabled = true
                    settings.allowFileAccess = false
                    webViewClient = object : WebViewClient() {
                        // `orpheus://` links only mean something inside NetEase's own app.
                        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) =
                            request.url.scheme != "https"
                    }
                    loadUrl(url)
                }
            },
            onRelease = WebView::destroy,
        )
    }
}
