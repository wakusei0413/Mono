package com.mono.mobile.ui

import android.text.format.Formatter
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.MonoPlayer
import com.mono.mobile.R
import com.mono.mobile.core.AudioQuality
import com.mono.mobile.core.SettingsState

private val CacheLimitsMb = listOf(0, 512, 1024, 2048, 5120)

@Composable
fun SettingsScreen(mono: MonoPlayer, onClose: () -> Unit) {
    val tokens = LocalTokens.current
    val context = LocalContext.current
    val state by mono.settings.collectAsStateWithLifecycle()
    val user by mono.user.collectAsStateWithLifecycle()
    var sheet by remember { mutableStateOf<Sheet?>(null) }
    var cacheBytes by remember { mutableLongStateOf(0) }
    LaunchedEffect(Unit) { mono.readCacheSize { cacheBytes = it } }
    val settings = state ?: return
    Column(Modifier.fillMaxSize().background(tokens.canvas).clickable(enabled = false) {}) {
        TopBar(stringResource(R.string.settings), onClose)
        Column(Modifier.verticalScroll(rememberScrollState()).navigationBarsPadding()) {
            Group(stringResource(R.string.playback))
            Value(stringResource(R.string.quality), qualityName(settings.quality)) { sheet = Sheet.Quality }
            Toggle(stringResource(R.string.autoplay), stringResource(R.string.autoplay_hint), settings.autoplay, mono.core::setAutoplay)
            Value(stringResource(R.string.sleep_timer), sleepLabel(settings)) { sheet = Sheet.Sleep }
            Group(stringResource(R.string.lyrics))
            Toggle(stringResource(R.string.translation), null, settings.showTranslation) { mono.core.toggleTranslation() }
            Toggle(stringResource(R.string.romaji), null, settings.showRomaji) { mono.core.toggleRomaji() }
            Group(stringResource(R.string.storage))
            Value(stringResource(R.string.cache_limit), cacheLimit(settings.cacheLimitMb.toInt())) { sheet = Sheet.Cache }
            Value(stringResource(R.string.clear_cache), Formatter.formatShortFileSize(context, cacheBytes)) {
                mono.core.clearCache()
                mono.readCacheSize { cacheBytes = it }
            }
            user?.let {
                Group(stringResource(R.string.account))
                Value(it.nickname, stringResource(R.string.sign_out)) { mono.core.logout() }
            }
            Group(stringResource(R.string.about))
            val version = remember { context.packageManager.getPackageInfo(context.packageName, 0).versionName.orEmpty() }
            Value("Mono", version) {}
        }
    }
    when (sheet) {
        Sheet.Quality -> QualitySheet(mono) { sheet = null }
        Sheet.Sleep -> SleepSheet(mono) { sheet = null }
        Sheet.Cache -> Choices(stringResource(R.string.cache_limit), { sheet = null }) {
            CacheLimitsMb.forEach { mb ->
                Choice(cacheLimit(mb), settings.cacheLimitMb.toInt() == mb) {
                    mono.core.setCacheLimitMb(mb.toULong())
                    sheet = null
                }
            }
        }
        null -> {}
    }
}

private enum class Sheet { Quality, Sleep, Cache }

@Composable
private fun cacheLimit(mb: Int) = if (mb == 0) stringResource(R.string.off) else if (mb < 1024) "$mb MB" else "${mb / 1024} GB"

@Composable
fun qualityName(quality: AudioQuality) = stringResource(
    when (quality) {
        AudioQuality.STANDARD -> R.string.quality_standard
        AudioQuality.HIGHER -> R.string.quality_higher
        AudioQuality.LOSSLESS -> R.string.quality_lossless
        AudioQuality.HI_RES -> R.string.quality_hires
    },
)

@Composable
fun sleepLabel(settings: SettingsState): String {
    val minutes = settings.sleepMinutes
    return when {
        settings.sleepAfterTrack -> stringResource(R.string.sleep_after_track)
        minutes != null -> stringResource(R.string.minutes, minutes.toInt())
        else -> stringResource(R.string.off)
    }
}

@Composable
fun QualitySheet(mono: MonoPlayer, onClose: () -> Unit) {
    val settings = mono.settings.collectAsStateWithLifecycle().value ?: return
    Choices(stringResource(R.string.quality), onClose) {
        AudioQuality.entries.forEach { quality ->
            val missing = settings.trackQualities.isNotEmpty() && quality !in settings.trackQualities
            Choice(
                qualityName(quality), quality == settings.quality,
                detail = if (missing) stringResource(R.string.quality_missing) else null,
            ) {
                mono.core.setQuality(quality)
                onClose()
            }
        }
    }
}

@Composable
fun SleepSheet(mono: MonoPlayer, onClose: () -> Unit) {
    val settings = mono.settings.collectAsStateWithLifecycle().value ?: return
    Choices(stringResource(R.string.sleep_timer), onClose) {
        val off = settings.sleepMinutes == null && !settings.sleepAfterTrack
        Choice(stringResource(R.string.off), off) {
            if (!off) mono.core.setSleepMinutes(0u)
            onClose()
        }
        listOf(15, 30, 45, 60, 90).forEach { minutes ->
            Choice(stringResource(R.string.minutes, minutes), false) {
                mono.core.setSleepMinutes(minutes.toUInt())
                onClose()
            }
        }
        Choice(stringResource(R.string.sleep_after_track), settings.sleepAfterTrack) {
            mono.core.sleepAfterTrack()
            onClose()
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Choices(title: String, onClose: () -> Unit, content: @Composable () -> Unit) {
    ModalBottomSheet(onDismissRequest = onClose, containerColor = LocalTokens.current.elevated) {
        SheetTitle(title)
        Column(Modifier.navigationBarsPadding()) { content() }
    }
}

@Composable
private fun Choice(text: String, selected: Boolean, detail: String? = null, onClick: () -> Unit) {
    val tokens = LocalTokens.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 20.dp, vertical = 13.dp),
    ) {
        Text(
            text,
            color = if (selected) tokens.accent else tokens.foreground,
            fontSize = 16.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            modifier = Modifier.weight(1f),
        )
        if (detail != null) Text(detail, color = tokens.muted, fontSize = 13.sp)
    }
}

@Composable
private fun Group(title: String) = Text(
    title,
    color = LocalTokens.current.muted,
    fontSize = 13.sp,
    modifier = Modifier.padding(start = 20.dp, top = 20.dp, bottom = 4.dp),
)

@Composable
private fun Value(title: String, value: String, onClick: () -> Unit) {
    val tokens = LocalTokens.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 20.dp, vertical = 14.dp),
    ) {
        Text(title, color = tokens.foreground, fontSize = 16.sp, modifier = Modifier.weight(1f))
        Text(value, color = tokens.muted, fontSize = 14.sp)
    }
}

@Composable
private fun Toggle(title: String, detail: String?, on: Boolean, onChange: (Boolean) -> Unit) {
    val tokens = LocalTokens.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().clickable { onChange(!on) }.padding(horizontal = 20.dp, vertical = 8.dp),
    ) {
        Column(Modifier.weight(1f)) {
            Text(title, color = tokens.foreground, fontSize = 16.sp)
            if (detail != null) Text(detail, color = tokens.muted, fontSize = 13.sp)
        }
        Switch(on, onCheckedChange = onChange)
    }
}
