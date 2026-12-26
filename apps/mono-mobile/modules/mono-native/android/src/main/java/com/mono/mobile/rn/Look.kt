package com.mono.mobile.rn

import android.content.Context
import android.os.Build
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import com.mono.mobile.ui.Appearance
import com.mono.mobile.ui.Tokens
import com.mono.mobile.ui.WallpaperColors

/** What JavaScript needs to draw in Mono's colors, by day and by night. */
internal fun lookOf(context: Context): Map<String, Any?> {
    Appearance.load(context)
    WallpaperColors.load(context)
    return mapOf(
        "appearance" to Appearance.current.name,
        "wallpaper" to WallpaperColors.on,
        "wallpaperSupported" to WallpaperColors.supported,
        "light" to palette(context, false),
        "dark" to palette(context, true),
    )
}

private fun palette(context: Context, dark: Boolean): Map<String, Any> {
    val own = Tokens.load(context.assets, dark)
    val tokens = if (WallpaperColors.on && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        own.recolored(if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context))
    } else own
    return mapOf(
        "dark" to dark,
        "heart" to tokens.heart.css(),
        "accent" to tokens.accent.css(),
        "onAccent" to tokens.onAccent.css(),
        "chosen" to tokens.chosen.css(),
        "onChosen" to tokens.onChosen.css(),
        "indicator" to tokens.indicator.css(),
        "onIndicator" to tokens.onIndicator.css(),
        "canvas" to tokens.canvas.css(),
        "elevated" to tokens.elevated.css(),
        "surface" to tokens.surface.css(),
        "border" to tokens.border.css(),
        "foreground" to tokens.foreground.css(),
        "muted" to tokens.muted.css(),
        "controlRadius" to tokens.controlRadius.value.toDouble(),
        "coverRadius" to tokens.coverRadius.value.toDouble(),
    )
}

private fun Color.css() = "#%06x".format(toArgb() and 0xffffff)
