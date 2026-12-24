import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

val repoRoot = rootDir.parentFile.parentFile
val cargoTarget = System.getenv("CARGO_TARGET_DIR")?.let(::File) ?: File(repoRoot, "target")
val rustLibs = layout.buildDirectory.dir("rust/jniLibs")
val rustBindings = layout.buildDirectory.dir("rust/kotlin")

android {
    namespace = "com.mono.mobile"
    compileSdk = 37
    ndkVersion = "28.2.13676358"

    defaultConfig {
        applicationId = "com.mono.mobile"
        minSdk = 26
        targetSdk = 36
        // The version stays at 0.1.1 until features and visuals match the desktop app.
        versionCode = 1
        versionName = "0.1.1"
        ndk { abiFilters += "arm64-v8a" }
    }

    buildTypes {
        // Compose is several times slower in debuggable builds, so phones get this one.
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.getByName("debug")
        }
        // Everyday build: as fast at run time as release, without the minute of R8 and lint.
        create("dev") {
            initWith(getByName("release"))
            isMinifyEnabled = false
            isShrinkResources = false
            matchingFallbacks += "release"
        }
    }
    lint { checkReleaseBuilds = false }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildFeatures { compose = true }

    sourceSets.getByName("main") {
        jniLibs.directories += rustLibs.get().asFile.path
        kotlin.directories += rustBindings.get().asFile.path
        assets.directories += File(repoRoot, "design").path
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2026.09.00")
    implementation(composeBom)
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.activity:activity-compose:1.13.1")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.11.1")
    implementation("androidx.media3:media3-session:1.11.2")
    implementation("io.coil-kt.coil3:coil-compose:3.6.3")
    implementation("io.coil-kt.coil3:coil-network-okhttp:3.6.3")
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")
    implementation("net.java.dev.jna:jna:5.19.1@aar")
}

// ---------------------------------------------------------------- Rust core

val sdkDir = System.getenv("ANDROID_HOME")
    ?: File(rootDir, "local.properties").takeIf { it.exists() }?.let { file ->
        Properties().apply { file.inputStream().use(::load) }.getProperty("sdk.dir")
    }

val buildRust = tasks.register<Exec>("buildRust") {
    description = "Compile crates/mono-ffi for the phone (cargo decides what is stale)."
    workingDir = repoRoot
    environment("ANDROID_NDK_HOME", File(sdkDir, "ndk/${android.ndkVersion}").path)
    commandLine(
        "cargo", "ndk", "-t", "arm64-v8a", "-P", "26", "-o", rustLibs.get().asFile.path,
        "build", "-p", "mono-ffi", "--lib", "--profile", "android",
    )
    outputs.upToDateWhen { false }
    outputs.dir(rustLibs)
}

val generateBindings = tasks.register<Exec>("generateBindings") {
    description = "Generate the Kotlin API of crates/mono-ffi."
    dependsOn(buildRust)
    val library = File(cargoTarget, "aarch64-linux-android/android/libmono_ffi.so")
    inputs.file(library)
    outputs.dir(rustBindings)
    workingDir = repoRoot
    commandLine(
        "cargo", "run", "-q", "-p", "mono-bindgen", "--", "generate", "--library", library.path,
        "--language", "kotlin", "--no-format", "--out-dir", rustBindings.get().asFile.path,
    )
}

tasks.named("preBuild") { dependsOn(generateBindings) }
