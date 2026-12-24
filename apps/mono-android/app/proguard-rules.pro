# JNA and the UniFFI bindings are reached by reflection and from native code.
-keep class com.sun.jna.** { *; }
-keep class com.mono.mobile.core.** { *; }
-keep class com.mono.mobile.NativeContext { *; }
-keep class com.mono.mobile.Crystal { *; }
-keep class com.mono.mobile.Crystal$Companion { *; }
-dontwarn java.awt.**
-keep class com.mono.mobile.LyricsStage { *; }
-keep class com.mono.mobile.LyricsStage$Companion { *; }
-keep class com.mono.mobile.Backdrop { *; }
