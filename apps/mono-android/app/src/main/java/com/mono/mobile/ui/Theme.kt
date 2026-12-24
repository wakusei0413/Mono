package com.mono.mobile.ui

import android.content.res.AssetManager
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import org.json.JSONObject

/** The colors and radii every Mono client shares, read from `design/tokens.json`. */
@Immutable
data class Tokens(
    val accent: Color,
    val canvas: Color,
    val chrome: Color,
    val elevated: Color,
    val surface: Color,
    val border: Color,
    val foreground: Color,
    val muted: Color,
    val controlRadius: Dp,
    val coverRadius: Dp,
) {
    companion object {
        fun load(assets: AssetManager): Tokens {
            val json = JSONObject(assets.open("tokens.json").bufferedReader().use { it.readText() })
            val dark = json.getJSONObject("dark_surface")
            val radius = json.getJSONObject("radius")
            fun JSONObject.color(key: String) = Color(android.graphics.Color.parseColor(getString(key)))
            return Tokens(
                accent = json.getJSONObject("brand").color("accent"),
                canvas = dark.color("canvas"),
                chrome = dark.color("chrome"),
                elevated = dark.color("elevated"),
                surface = dark.color("surface"),
                border = dark.color("border"),
                foreground = dark.color("foreground"),
                muted = dark.color("muted_foreground"),
                controlRadius = radius.getDouble("control_px").dp,
                coverRadius = radius.getDouble("cover_px").dp,
            )
        }
    }
}

val LocalTokens = staticCompositionLocalOf<Tokens> { error("MonoTheme is missing") }

@Composable
fun MonoTheme(content: @Composable () -> Unit) {
    val assets = LocalContext.current.assets
    val tokens = remember { Tokens.load(assets) }
    val colors = remember {
        darkColorScheme(
            primary = tokens.accent,
            onPrimary = Color.White,
            background = tokens.canvas,
            surface = tokens.canvas,
            surfaceContainer = tokens.elevated,
            onBackground = tokens.foreground,
            onSurface = tokens.foreground,
            onSurfaceVariant = tokens.muted,
            outline = tokens.border,
        )
    }
    MaterialTheme(colorScheme = colors) {
        CompositionLocalProvider(LocalTokens provides tokens, content = content)
    }
}
