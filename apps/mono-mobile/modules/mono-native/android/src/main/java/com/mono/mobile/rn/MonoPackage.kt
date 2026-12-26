package com.mono.mobile.rn

import android.content.Context
import com.mono.mobile.Updates
import expo.modules.core.interfaces.Package
import expo.modules.core.interfaces.ReactNativeHostHandler

/** Starts the interface that was downloaded last instead of the one in the app. */
class MonoPackage : Package {
    override fun createReactNativeHostHandlers(context: Context): List<ReactNativeHostHandler> = listOf(
        object : ReactNativeHostHandler {
            override fun getJSBundleFile(useDeveloperSupport: Boolean): String? =
                if (useDeveloperSupport) null else Updates.interfaceToStart(context)

            override fun onReactInstanceException(useDeveloperSupport: Boolean, exception: Exception) {
                if (useDeveloperSupport) return
                Updates.crashed()
                // With a handler like this one Expo no longer throws by itself.
                throw exception
            }
        },
    )
}
