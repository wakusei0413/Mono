package com.mono.mobile.ui

import androidx.annotation.DrawableRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.withFrameMillis
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import coil3.compose.AsyncImage
import com.mono.mobile.Playback
import com.mono.mobile.core.PlayState
import com.mono.mobile.core.coverUrl

@Composable
fun Cover(url: String?, size: Dp, radius: Dp, modifier: Modifier = Modifier) {
    val px = with(LocalDensity.current) { size.roundToPx() }
    val model = remember(url, px) { url?.let { coverUrl(it, px.toUInt()) } }
    AsyncImage(
        model = model,
        contentDescription = null,
        contentScale = ContentScale.Crop,
        modifier = modifier
            .size(size)
            .clip(RoundedCornerShape(radius))
            .background(LocalTokens.current.surface),
    )
}

@Composable
fun IconButton(
    @DrawableRes icon: Int,
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    size: Dp = 48.dp,
    iconSize: Dp = 24.dp,
    tint: Color = LocalTokens.current.foreground,
) {
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(size)
            .clip(CircleShape)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = ripple(color = tint),
                role = Role.Button,
                onClickLabel = label,
                onClick = onClick,
            ),
    ) {
        Icon(painterResource(icon), label, Modifier.size(iconSize), tint)
    }
}

fun Modifier.pressable(enabled: Boolean, onClick: () -> Unit) = clickable(enabled = enabled, role = Role.Button, onClick = onClick)

/** The live position, updated about four times a second while [visible] and playing. */
@Composable
fun rememberPosition(playback: Playback, visible: Boolean = true): Long {
    var position by remember { mutableLongStateOf(playback.positionMs()) }
    LaunchedEffect(playback, visible) {
        position = playback.positionMs()
        while (visible && playback.player.state == PlayState.PLAYING) {
            kotlinx.coroutines.delay(250)
            withFrameMillis { }
            position = playback.positionMs()
        }
    }
    return position
}

fun formatTime(ms: Long): String {
    val seconds = ms.coerceAtLeast(0) / 1000
    val h = seconds / 3600
    val m = seconds / 60 % 60
    val s = (seconds % 60).toString().padStart(2, '0')
    return if (h > 0) "$h:${m.toString().padStart(2, '0')}:$s" else "$m:$s"
}
