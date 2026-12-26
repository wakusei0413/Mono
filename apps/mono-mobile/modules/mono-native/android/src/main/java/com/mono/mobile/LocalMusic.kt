package com.mono.mobile

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.provider.MediaStore
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

/** A folder with music, including the folders in it. */
data class MusicFolder(val path: String, val songs: Int)

/** Finds where the phone keeps its music. The Rust library reads the files themselves. */
object LocalMusic {
    val permission = if (Build.VERSION.SDK_INT >= 33) Manifest.permission.READ_MEDIA_AUDIO else Manifest.permission.READ_EXTERNAL_STORAGE

    fun allowed(context: Context) = context.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    suspend fun folders(context: Context): List<MusicFolder> = withContext(Dispatchers.IO) {
        val counts = sortedMapOf<String, Int>()
        @Suppress("DEPRECATION") val path = MediaStore.Audio.Media.DATA
        // Not every recorder and ringtone app says what its files are: leave out what is too short for a song.
        val songs = "${MediaStore.Audio.Media.IS_MUSIC} != 0 AND ${MediaStore.Audio.Media.DURATION} >= 45000"
        context.contentResolver.query(MediaStore.Audio.Media.EXTERNAL_CONTENT_URI, arrayOf(path), songs, null, null)?.use { cursor ->
            while (cursor.moveToNext()) {
                val folder = cursor.getString(0)?.let { File(it).parent } ?: continue
                counts.merge(folder, 1, Int::plus)
            }
        }
        // The library looks into subfolders by itself, so only the outermost are offered.
        val outer = counts.keys.filter { folder -> counts.keys.none { it != folder && folder.startsWith("$it/") } }
        outer.map { root -> MusicFolder(root, counts.entries.sumOf { (folder, n) -> if (folder == root || folder.startsWith("$root/")) n else 0 }) }
            .sortedByDescending { it.songs }
    }
}
