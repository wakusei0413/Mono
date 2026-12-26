package com.mono.mobile

import android.content.Context

/** Hands the JVM and the application context to the Rust audio backend. */
object NativeContext {
    init {
        System.loadLibrary("mono_ffi")
    }

    @JvmStatic
    external fun init(context: Context)
}
