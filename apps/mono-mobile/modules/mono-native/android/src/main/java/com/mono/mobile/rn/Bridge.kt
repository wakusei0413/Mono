package com.mono.mobile.rn

import com.mono.mobile.core.ArtistItem
import com.mono.mobile.core.PageRoute
import com.mono.mobile.core.TrackItem
import org.json.JSONArray
import org.json.JSONObject
import java.lang.reflect.Field
import java.lang.reflect.Modifier
import java.util.concurrent.ConcurrentHashMap

/**
 * Any record of the core as plain maps and lists, so that a new field in Rust reaches
 * JavaScript without code here. Enums become their name; variants with data get a `type`.
 */
internal fun plain(value: Any?): Any? = when (value) {
    null, is Boolean, is String, is Int, is Double -> value
    is Number -> value.toDouble()
    is UByte -> value.toDouble()
    is UShort -> value.toDouble()
    is UInt -> value.toDouble()
    is ULong -> value.toDouble()
    is Enum<*> -> value.name
    is Iterable<*> -> value.map(::plain)
    else -> HashMap<String, Any?>().also { out ->
        val shape = shapeOf(value.javaClass)
        shape.variant?.let { out["type"] = it }
        for (field in shape.fields) out[field.name] = plain(field.get(value))
    }
}

private class Shape(val variant: String?, val fields: List<Field>)

private val shapes = ConcurrentHashMap<Class<*>, Shape>()

private fun shapeOf(type: Class<*>) = shapes.getOrPut(type) {
    Shape(
        // The variants of a sealed class are nested in it.
        type.simpleName.takeIf { type.superclass != Any::class.java },
        type.declaredFields.filterNot { Modifier.isStatic(it.modifiers) || it.isSynthetic }.onEach { it.isAccessible = true },
    )
}

/** The opposite way: what JavaScript sent, as maps and lists. */
internal fun fromJson(value: Any?): Any? = when (value) {
    null, JSONObject.NULL -> null
    is JSONArray -> List(value.length()) { fromJson(value.get(it)) }
    is JSONObject -> value.keys().asSequence().associateWith { fromJson(value.get(it)) }
    else -> value
}

internal fun route(from: Map<*, *>): PageRoute {
    fun text(key: String) = from[key] as? String ?: ""
    return when (val type = from["type"]) {
        "Home" -> PageRoute.Home
        "Daily" -> PageRoute.Daily(text("provider"))
        "Radio" -> PageRoute.Radio(text("provider"))
        "Liked" -> PageRoute.Liked(text("provider"))
        "Recent" -> PageRoute.Recent
        "Charts" -> PageRoute.Charts
        "Library" -> PageRoute.Library
        "Playlist" -> PageRoute.Playlist(text("provider"), text("id"))
        "Album" -> PageRoute.Album(text("provider"), text("id"))
        "Artist" -> PageRoute.Artist(text("provider"), text("id"))
        "Chart" -> PageRoute.Chart(text("provider"), text("id"))
        "Hybrid" -> PageRoute.Hybrid(text("id"))
        "Search" -> PageRoute.Search(text("keyword"))
        else -> throw IllegalArgumentException("Unknown route $type")
    }
}

internal fun track(from: Map<*, *>): TrackItem {
    fun text(key: String) = from[key] as? String ?: ""
    return TrackItem(
        provider = text("provider"),
        id = text("id"),
        name = text("name"),
        alias = from["alias"] as? String,
        artists = text("artists"),
        artistList = (from["artistList"] as? List<*>).orEmpty().filterIsInstance<Map<*, *>>()
            .map { ArtistItem(it["id"] as? String ?: "", it["name"] as? String ?: "") },
        album = text("album"),
        albumId = text("albumId"),
        coverUrl = from["coverUrl"] as? String,
        durationMs = (from["durationMs"] as? Number ?: 0).toLong().toULong(),
        vip = from["vip"] == true,
        likeKey = text("likeKey"),
    )
}
