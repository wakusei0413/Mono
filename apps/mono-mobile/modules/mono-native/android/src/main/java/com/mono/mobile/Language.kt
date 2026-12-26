package com.mono.mobile

import android.content.Context
import android.content.res.Configuration
import android.content.res.Resources
import java.util.Locale

/** The language of the app: the system's, or the one chosen in the settings (`auto`, `zh-CN`, `en`). */
object Language {
    private fun store(context: Context) = context.getSharedPreferences("language", Context.MODE_PRIVATE)

    fun chosen(context: Context): String = store(context).getString("key", null) ?: "auto"

    fun choose(context: Context, key: String) {
        store(context).edit().putString("key", key).apply()
        apply(context)
    }

    private fun locale(context: Context): Locale = when (val key = chosen(context)) {
        "auto" -> Resources.getSystem().configuration.locales[0]
        else -> Locale.forLanguageTag(key)
    }

    /** For dates and for the interface in JavaScript. */
    fun apply(context: Context) = Locale.setDefault(locale(context))

    fun isChinese(context: Context) = locale(context).language == "zh"

    /** A context whose texts are in the chosen language. */
    fun wrap(context: Context): Context = if (chosen(context) == "auto") context else {
        context.createConfigurationContext(Configuration(context.resources.configuration).apply { setLocale(locale(context)) })
    }
}
