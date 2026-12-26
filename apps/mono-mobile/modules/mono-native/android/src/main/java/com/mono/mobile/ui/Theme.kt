package com.mono.mobile.ui

import android.app.UiModeManager
import android.content.Context
import android.content.res.AssetManager
import android.os.Build
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.LocalActivity
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.ColorScheme
import androidx.compose.material3.MaterialExpressiveTheme
import androidx.compose.material3.MotionScheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import org.json.JSONObject

/**
 * The colors and radii every Mono client shares, read from `design/tokens.json`,
 * or the phone's own colors in the same roles.
 */
@Immutable
data class Tokens(
    val dark: Boolean,
    /** Hearts stay red, whatever the accent. */
    val heart: Color,
    val accent: Color,
    val onAccent: Color,
    /** The chosen one of a row of buttons. */
    val chosen: Color,
    val onChosen: Color,
    /** Behind the icon of the current tab. */
    val indicator: Color,
    val onIndicator: Color,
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
        private val loaded = arrayOfNulls<Tokens>(2)

        /** Every native view asks for them, so the file is read only once. */
        fun load(assets: AssetManager, dark: Boolean): Tokens {
            val at = if (dark) 1 else 0
            return loaded[at] ?: read(assets, dark).also { loaded[at] = it }
        }

        private fun read(assets: AssetManager, dark: Boolean): Tokens {
            val json = JSONObject(assets.open("tokens.json").bufferedReader().use { it.readText() })
            val surface = json.getJSONObject(if (dark) "dark_surface" else "light_surface")
            val radius = json.getJSONObject("radius")
            fun JSONObject.color(key: String) = Color(android.graphics.Color.parseColor(getString(key)))
            val brand = json.getJSONObject("brand").color("accent")
            return Tokens(
                dark = dark,
                heart = brand,
                accent = brand,
                onAccent = Color.White,
                chosen = surface.color("foreground"),
                onChosen = surface.color("canvas"),
                indicator = surface.color("surface"),
                onIndicator = surface.color("foreground"),
                canvas = surface.color("canvas"),
                chrome = surface.color("chrome"),
                elevated = surface.color("elevated"),
                surface = surface.color("surface"),
                border = surface.color("border"),
                foreground = surface.color("foreground"),
                muted = surface.color("muted_foreground"),
                controlRadius = radius.getDouble("control_px").dp,
                coverRadius = radius.getDouble("cover_px").dp,
            )
        }
    }

    /** Material You: each role in its own pair, so that the contrast holds. */
    fun recolored(scheme: ColorScheme) = copy(
        accent = scheme.primary,
        onAccent = scheme.onPrimary,
        chosen = scheme.secondary,
        onChosen = scheme.onSecondary,
        indicator = scheme.secondaryContainer,
        onIndicator = scheme.onSecondaryContainer,
        canvas = scheme.surface,
        chrome = scheme.surfaceContainerLow,
        elevated = scheme.surfaceContainer,
        surface = scheme.surfaceContainerHigh,
        border = scheme.outlineVariant,
        foreground = scheme.onSurface,
        muted = scheme.onSurfaceVariant,
    )
}

val LocalTokens = staticCompositionLocalOf<Tokens> { error("MonoTheme is missing") }

/** Day, night, or whatever the phone is set to. */
enum class Appearance {
    System, Light, Dark;

    companion object {
        private const val KEY = "appearance"
        internal fun store(context: Context) = context.getSharedPreferences("ui", Context.MODE_PRIVATE)

        var current by mutableStateOf(System)
            private set

        fun load(context: Context) {
            val saved = store(context).getString(KEY, null)
            current = entries.find { it.name == saved } ?: System
        }

        fun choose(context: Context, appearance: Appearance) {
            current = appearance
            store(context).edit().putString(KEY, appearance.name).apply()
            // So that the launch screen matches too.
            if (Build.VERSION.SDK_INT >= 31) {
                context.getSystemService(UiModeManager::class.java).setApplicationNightMode(
                    when (appearance) {
                        System -> UiModeManager.MODE_NIGHT_AUTO
                        Light -> UiModeManager.MODE_NIGHT_NO
                        Dark -> UiModeManager.MODE_NIGHT_YES
                    },
                )
            }
        }
    }
}

/** Android takes a palette from the wallpaper; off, Mono wears its own colors. */
object WallpaperColors {
    private const val KEY = "wallpaper_colors"
    val supported = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S

    var on by mutableStateOf(supported)
        private set

    fun load(context: Context) {
        on = supported && Appearance.store(context).getBoolean(KEY, true)
    }

    fun choose(context: Context, on: Boolean) {
        this.on = on
        Appearance.store(context).edit().putBoolean(KEY, on).apply()
    }
}

@Composable
fun MonoTheme(content: @Composable () -> Unit) {
    val dark = when (Appearance.current) {
        Appearance.System -> isSystemInDarkTheme()
        Appearance.Light -> false
        Appearance.Dark -> true
    }
    MonoTheme(dark, content)
}

@Composable
fun MonoTheme(dark: Boolean, content: @Composable () -> Unit) {
    val context = LocalContext.current
    val own = remember(dark) { Tokens.load(context.assets, dark) }
    val configuration = LocalConfiguration.current
    val wallpaper = WallpaperColors.on
    val (tokens, colors) = remember(own, wallpaper, configuration) {
        if (wallpaper && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val scheme = if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
            own.recolored(scheme) to scheme
        } else {
            own to own.scheme()
        }
    }
    MaterialExpressiveTheme(colorScheme = colors, motionScheme = MotionScheme.expressive()) {
        CompositionLocalProvider(LocalTokens provides tokens, content = content)
    }
}

/** Mono's colors in Material's roles. */
private fun Tokens.scheme(): ColorScheme {
    val base = if (dark) darkColorScheme() else lightColorScheme()
    return base.copy(
        primary = accent,
        onPrimary = onAccent,
        background = canvas,
        surface = canvas,
        surfaceContainerLow = elevated,
        surfaceContainer = elevated,
        surfaceContainerHigh = elevated,
        surfaceContainerHighest = surface,
        onBackground = foreground,
        onSurface = foreground,
        onSurfaceVariant = muted,
        outline = border,
        outlineVariant = border,
        primaryContainer = accent.copy(alpha = 0.16f).compositeOver(canvas),
        onPrimaryContainer = accent,
        secondaryContainer = surface,
        onSecondaryContainer = foreground,
        inverseSurface = foreground,
        inverseOnSurface = canvas,
        inversePrimary = accent,
    )
}

/** Dark clock and gesture bar over a light page, white ones over a dark page. */
@Composable
fun SystemBars(overLight: Boolean) {
    val activity = LocalActivity.current as? ComponentActivity ?: return
    LaunchedEffect(activity, overLight) {
        val clear = android.graphics.Color.TRANSPARENT
        val style = if (overLight) SystemBarStyle.light(clear, clear) else SystemBarStyle.dark(clear)
        activity.enableEdgeToEdge(style, style)
    }
}
