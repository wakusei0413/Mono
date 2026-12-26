package com.mono.mobile.ui

import android.content.ContentValues
import android.content.Context
import android.graphics.Bitmap
import android.provider.MediaStore
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicSecureTextField
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.MonoPlayer
import com.mono.mobile.R
import com.mono.mobile.core.LoginState
import com.mono.mobile.core.QrCode
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.delay

private const val RESEND_SECONDS = 60

private enum class Method(val label: Int) {
    Sync(R.string.login_sync),
    Sms(R.string.login_sms),
    Password(R.string.login_password),
    Qr(R.string.login_qr),
}

@Composable
fun LoginScreen(mono: MonoPlayer, provider: String, onVerify: (Verification) -> Unit, onClose: () -> Unit) {
    val tokens = LocalTokens.current
    val state by mono.login.collectAsStateWithLifecycle()
    val platforms by mono.platforms.collectAsStateWithLifecycle()
    val platform = platforms.find(provider)
    val name = platform?.name.orEmpty()
    val offered = platform?.login
    val methods = listOfNotNull(
        Method.Sync,
        Method.Sms.takeIf { offered?.sms == true },
        Method.Password.takeIf { offered?.password == true },
        Method.Qr.takeIf { offered?.qr == true },
    )
    var method by rememberSaveable { mutableStateOf(Method.Sync) }
    // The scanned account, kept in memory to try again after a verification.
    var scanned by remember { mutableStateOf<String?>(null) }
    // Forget the result of an earlier visit before reacting to `Done`.
    var ready by remember { mutableStateOf(false) }
    DisposableEffect(Unit) {
        mono.core.resetLogin()
        onDispose { mono.core.resetLogin() }
    }
    LaunchedEffect(state) {
        if (state != LoginState.Done) ready = true else if (ready) onClose()
    }
    LaunchedEffect(method) { if (method == Method.Qr) mono.core.loginWithQr(provider) }
    BackHandler(onBack = onClose)

    Column(
        Modifier
            .fillMaxSize()
            .background(tokens.canvas)
            // Keep touches away from the page below.
            .pointerInput(Unit) {}
            .systemBarsPadding()
            .imePadding()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 24.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        IconButton(R.drawable.ic_close, stringResource(R.string.collapse), onClose, Modifier.padding(top = 4.dp))
        Text(
            stringResource(R.string.sign_in_title, name),
            color = tokens.foreground, fontSize = 26.sp, fontWeight = FontWeight.Bold,
        )
        Row(
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(tokens.controlRadius * 1.5f))
                .background(tokens.surface)
                .padding(4.dp),
        ) {
            methods.forEach { entry ->
                val selected = entry == method
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .weight(1f)
                        .height(40.dp)
                        .clip(RoundedCornerShape(tokens.controlRadius))
                        .background(if (selected) tokens.accent else Color.Transparent)
                        .clickable {
                            if (!selected) {
                                mono.core.resetLogin()
                                method = entry
                            }
                        },
                ) {
                    Text(stringResource(entry.label), color = if (selected) tokens.onAccent else tokens.muted, fontSize = 15.sp)
                }
            }
        }
        when (method) {
            Method.Sync -> SyncForm(mono, name, state) { scanned = it }
            Method.Sms -> SmsForm(mono, provider, state)
            Method.Password -> PasswordForm(mono, provider, state)
            Method.Qr -> QrForm(mono, provider, name, platform?.app, state)
        }
        (state as? LoginState.Failed)?.let { failed ->
            Text(failed.error, color = MaterialTheme.colorScheme.error, fontSize = 14.sp)
            failed.verifyUrl?.let { url ->
                VerifyButton {
                    onVerify(
                        Verification(url) {
                            val account = scanned
                            when {
                                method == Method.Qr -> mono.core.loginWithQr(provider)
                                method == Method.Sync && account != null -> mono.core.importAccount(account)
                                else -> mono.core.resetLogin()
                            }
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun SyncForm(mono: MonoPlayer, name: String, state: LoginState, onScanned: (String) -> Unit) {
    val tokens = LocalTokens.current
    var invalid by remember { mutableStateOf(false) }
    val scanner = rememberLauncherForActivityResult(ScanContract()) { result ->
        val text = result.contents ?: return@rememberLauncherForActivityResult
        invalid = !mono.core.importAccount(text)
        if (!invalid) onScanned(text)
    }
    val prompt = stringResource(R.string.sync_prompt)
    Text(stringResource(R.string.sync_hint, name), color = tokens.muted, fontSize = 15.sp, lineHeight = 22.sp)
    Submit(state, enabled = true, label = R.string.sync_scan) {
        invalid = false
        scanner.launch(
            ScanOptions()
                .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                .setPrompt(prompt)
                .setBeepEnabled(false)
                .setOrientationLocked(false)
                // The code carries a whole session, so it is dense.
                .addExtra("TRY_HARDER", true),
        )
    }
    if (invalid) Text(stringResource(R.string.sync_invalid), color = MaterialTheme.colorScheme.error, fontSize = 14.sp)
}

@Composable
private fun SmsForm(mono: MonoPlayer, provider: String, state: LoginState) {
    val country = rememberTextFieldState("86")
    val phone = rememberTextFieldState()
    val code = rememberTextFieldState()
    var wait by rememberSaveable { mutableIntStateOf(0) }
    LaunchedEffect(state) { if (state == LoginState.CodeSent) wait = RESEND_SECONDS }
    LaunchedEffect(wait) {
        if (wait > 0) {
            delay(1000)
            wait--
        }
    }
    val submit = { mono.core.loginWithCode(provider, phone.text.toString(), code.text.toString(), country.text.toString()) }
    PhoneFields(country, phone, R.string.phone, KeyboardType.Phone)
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Field(code, stringResource(R.string.sms_code), Modifier.weight(1f), KeyboardType.Number, onDone = submit)
        TextButton(
            enabled = wait == 0 && phone.text.isNotBlank() && state != LoginState.SendingCode && state != LoginState.Verifying,
            onClick = { mono.core.sendLoginCode(provider, phone.text.toString(), country.text.toString()) },
        ) {
            when {
                state == LoginState.SendingCode -> Spinner(18.dp)
                wait > 0 -> Text(stringResource(R.string.resend_in, wait))
                else -> Text(stringResource(R.string.send_code))
            }
        }
    }
    if (state == LoginState.CodeSent) {
        Text(stringResource(R.string.code_sent), color = LocalTokens.current.muted, fontSize = 14.sp)
    }
    Submit(state, enabled = phone.text.isNotBlank() && code.text.isNotBlank(), onClick = submit)
}

@Composable
private fun PasswordForm(mono: MonoPlayer, provider: String, state: LoginState) {
    val country = rememberTextFieldState("86")
    val account = rememberTextFieldState()
    // Not saveable on purpose: the password never leaves memory.
    val password = remember { TextFieldState() }
    val submit = {
        mono.core.loginWithPassword(provider, account.text.toString(), password.text.toString(), country.text.toString())
    }
    PhoneFields(country, account, R.string.phone_or_email, KeyboardType.Email)
    Field(password, stringResource(R.string.password), Modifier.fillMaxWidth(), secure = true, onDone = submit)
    Submit(state, enabled = account.text.isNotBlank() && password.text.isNotEmpty(), onClick = submit)
}

@Composable
private fun PhoneFields(country: TextFieldState, phone: TextFieldState, hint: Int, keyboard: KeyboardType) {
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Field(country, stringResource(R.string.country_code), Modifier.width(84.dp), KeyboardType.Phone, prefix = "+")
        Field(phone, stringResource(hint), Modifier.weight(1f), keyboard)
    }
}

@Composable
private fun QrForm(mono: MonoPlayer, provider: String, name: String, appPackage: String?, state: LoginState) {
    val tokens = LocalTokens.current
    val context = LocalContext.current
    Column(
        Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        val bitmap = (state as? LoginState.Qr)?.let { qr -> remember(qr.code) { qr.code.toBitmap() } }
        Box(
            Modifier.size(240.dp).clip(RoundedCornerShape(tokens.coverRadius)).background(Color.White),
            Alignment.Center,
        ) {
            when {
                bitmap != null -> Image(
                    bitmap.asImageBitmap(), null, Modifier.fillMaxSize(), filterQuality = FilterQuality.None,
                )
                state is LoginState.Failed || state == LoginState.QrExpired ->
                    TextButton(onClick = { mono.core.loginWithQr(provider) }) { Text(stringResource(R.string.qr_refresh)) }
                else -> Spinner(32.dp)
            }
        }
        val hint = when {
            state == LoginState.QrExpired -> R.string.qr_expired
            state == LoginState.Verifying -> R.string.verifying
            (state as? LoginState.Qr)?.scanned == true -> R.string.qr_scanned
            else -> R.string.qr_hint
        }
        Text(stringResource(hint, name), color = tokens.muted, fontSize = 14.sp, textAlign = TextAlign.Center)
        if (bitmap != null) {
            var saved by remember(bitmap) { mutableStateOf<Boolean?>(null) }
            TextButton(onClick = { saved = context.saveToGallery(bitmap) }) {
                Text(
                    stringResource(
                        when (saved) {
                            null -> R.string.qr_save
                            true -> R.string.qr_saved
                            false -> R.string.qr_save_failed
                        },
                    ),
                )
            }
            val app = remember(appPackage) { appPackage?.let(context.packageManager::getLaunchIntentForPackage) }
            if (app != null) {
                TextButton(onClick = { context.startActivity(app) }) { Text(stringResource(R.string.open_platform, name)) }
            }
        }
    }
}

/** 16 pixels per module with the quiet zone scanners need. */
private fun QrCode.toBitmap(): Bitmap {
    val scale = 16
    val border = 4
    val n = width.toInt()
    val side = (n + border * 2) * scale
    val pixels = IntArray(side * side) { i ->
        val x = i % side / scale - border
        val y = i / side / scale - border
        val dark = x in 0 until n && y in 0 until n && modules[y * n + x]
        if (dark) android.graphics.Color.BLACK else android.graphics.Color.WHITE
    }
    return Bitmap.createBitmap(pixels, side, side, Bitmap.Config.ARGB_8888)
}

private fun Context.saveToGallery(bitmap: Bitmap): Boolean = runCatching {
    val values = ContentValues().apply {
        put(MediaStore.Images.Media.DISPLAY_NAME, "mono-login-${System.currentTimeMillis()}.png")
        put(MediaStore.Images.Media.MIME_TYPE, "image/png")
    }
    val uri = checkNotNull(contentResolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values))
    checkNotNull(contentResolver.openOutputStream(uri)).use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
}.getOrDefault(false)

@Composable
private fun Submit(state: LoginState, enabled: Boolean, label: Int = R.string.sign_in, onClick: () -> Unit) {
    val tokens = LocalTokens.current
    val focus = LocalFocusManager.current
    val busy = state == LoginState.Verifying
    Button(
        enabled = enabled && !busy,
        onClick = {
            focus.clearFocus()
            onClick()
        },
        shape = RoundedCornerShape(tokens.controlRadius * 1.5f),
        colors = ButtonDefaults.buttonColors(containerColor = tokens.accent, contentColor = tokens.onAccent),
        modifier = Modifier.fillMaxWidth().height(50.dp),
    ) {
        Text(stringResource(if (busy) R.string.verifying else label), fontSize = 16.sp)
    }
}

@Composable
private fun Field(
    state: TextFieldState,
    hint: String,
    modifier: Modifier,
    keyboard: KeyboardType = KeyboardType.Text,
    secure: Boolean = false,
    prefix: String = "",
    onDone: (() -> Unit)? = null,
) {
    val tokens = LocalTokens.current
    val style = TextStyle(color = tokens.foreground, fontSize = 16.sp)
    val action = if (onDone != null) ImeAction.Done else ImeAction.Next
    val decorated: @Composable (@Composable () -> Unit) -> Unit = { field ->
        Row(
            Modifier
                .height(50.dp)
                .clip(RoundedCornerShape(tokens.controlRadius * 1.5f))
                .background(tokens.surface)
                .padding(horizontal = 14.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (prefix.isNotEmpty()) Text(prefix, color = tokens.muted, fontSize = 16.sp)
            Box(Modifier.weight(1f)) {
                if (state.text.isEmpty()) Text(hint, color = tokens.muted, fontSize = 16.sp, maxLines = 1)
                field()
            }
        }
    }
    if (secure) {
        BasicSecureTextField(
            state, modifier, textStyle = style, cursorBrush = SolidColor(tokens.accent),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = action),
            onKeyboardAction = { default -> onDone?.invoke() ?: default() },
            decorator = { decorated(it) },
        )
    } else {
        BasicTextField(
            state, modifier, textStyle = style, cursorBrush = SolidColor(tokens.accent),
            lineLimits = TextFieldLineLimits.SingleLine,
            keyboardOptions = KeyboardOptions(keyboardType = keyboard, imeAction = action),
            onKeyboardAction = { default -> onDone?.invoke() ?: default() },
            decorator = { decorated(it) },
        )
    }
}
