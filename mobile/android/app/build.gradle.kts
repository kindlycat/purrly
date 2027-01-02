import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// What `crates/purrly-ffi/build-android.sh` makes.
val core = rootProject.layout.projectDirectory.dir("../../target/android")

// The key for Google Play. Not in the repository: without it, release builds are not signed.
val signing = rootProject.file("signing.properties").takeIf { it.exists() }?.let { file ->
    Properties().apply { file.inputStream().use { load(it) } }
}

android {
    namespace = "com.purrly.app"
    compileSdk { version = release(37) { minorApiLevel = 2 } }
    // To strip the core's library.
    ndkVersion = "29.0.14206865"

    defaultConfig {
        applicationId = "io.github.kindlycat.purrly"
        minSdk = 29
        targetSdk = 36
        // The Makefile gives the number for releases.
        versionCode = providers.gradleProperty("buildNumber").orNull?.toIntOrNull() ?: 1
        versionName = "0.1.0"
        ndk { abiFilters += "arm64-v8a" }
        manifestPlaceholders["appName"] = "Purrly"
    }

    signingConfigs {
        signing?.let {
            create("release") {
                storeFile = rootProject.file(it.getProperty("storeFile"))
                storePassword = it.getProperty("storePassword")
                keyAlias = it.getProperty("keyAlias")
                keyPassword = it.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".dev"
            manifestPlaceholders["appName"] = "Purrly-dev"
        }
        release {
            signingConfig = signingConfigs.findByName("release")
            // What it must not remove or rename is in `src/main/keepRules/`.
            optimization { enable = true }
        }
        // As quick as a release build, for those who build it themselves. It can be
        // installed next to the one from Google Play.
        create("dev") {
            initWith(getByName("release"))
            optimization { enable = true }
            applicationIdSuffix = ".dev"
            manifestPlaceholders["appName"] = "Purrly-dev"
            signingConfig = signingConfigs.getByName("debug")
            matchingFallbacks += "release"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures { compose = true }

    sourceSets["main"].apply {
        kotlin.directories.add(core.dir("kotlin").asFile.path)
        jniLibs.directories.add(core.dir("jniLibs").asFile.path)
        // The sound for mentions.
        assets.directories.add(rootProject.file("../../assets/sounds").path)
    }
}

val checkCore = tasks.register("checkCore") {
    val library = core.file("jniLibs/arm64-v8a/libpurrly_ffi.so").asFile
    doLast {
        if (!library.exists()) error("Build the core first: crates/purrly-ffi/build-android.sh")
    }
}

tasks.named("preBuild") { dependsOn(checkCore) }

dependencies {
    val compose = platform("androidx.compose:compose-bom:2026.12.00")
    implementation(compose)
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.activity:activity-compose:1.13.1")
    implementation("androidx.core:core-ktx:1.20.0")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.11.1")
    implementation("androidx.lifecycle:lifecycle-process:2.11.1")
    implementation("androidx.media3:media3-exoplayer:1.11.2")
    implementation("androidx.media3:media3-exoplayer-hls:1.11.2")
    implementation("androidx.media3:media3-session:1.11.2")
    implementation("androidx.recyclerview:recyclerview:1.4.0")
    implementation("androidx.webkit:webkit:1.18.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.11.0")
    // The generated bindings call the core through it.
    implementation("net.java.dev.jna:jna:5.19.1@aar")
}
