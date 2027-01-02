buildscript {
    if (providers.gradleProperty("enableFcm").orNull == "true") {
        repositories {
            google()
            mavenCentral()
        }
        dependencies { classpath("com.google.gms:google-services:4.6.0") }
    }
}

plugins {
    id("com.android.application") version "9.5.3"
    id("org.jetbrains.kotlin.plugin.compose") version "2.4.10"
}

val enableFcm = providers.gradleProperty("enableFcm").orNull == "true"
val testLoopback = providers.gradleProperty("testLoopback").orNull == "true"
if (enableFcm) apply(plugin = "com.google.gms.google-services")

android {
    namespace = "nz.ripcord"
    compileSdk = 37
    ndkVersion = "27.1.12297006"

    defaultConfig {
        applicationId = "nz.ripcord"
        minSdk = 34
        targetSdk = 37
        versionName = rootProject.file("../version.txt").readText().trim()
        versionCode = versionName!!.split('.').fold(0) { code, part -> code * 100 + part.toInt() }
        ndk { abiFilters += "arm64-v8a" }
        buildConfigField("boolean", "FCM_ENABLED", enableFcm.toString())
        manifestPlaceholders["cleartext"] = "false"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildTypes {
        debug { manifestPlaceholders["cleartext"] = testLoopback.toString() }
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    sourceSets {
        getByName("main") {
            kotlin.directories.add("../build/generated/kotlin")
            kotlin.directories.add(if (enableFcm) "src/fcm/java" else "src/noFcm/java")
        }
        for (variant in listOf("debug", "release")) {
            val profile = if (variant == "debug" && testLoopback) "debug" else "release"
            val libs = "../build/$profile/jniLibs"
            getByName(variant) {
                jniLibs.directories.add(libs)
                if (enableFcm) manifest.srcFile("src/fcm/AndroidManifest.xml")
            }
            // AGP silently skips absent JNI source directories. Require the profile
            // selected above for APKs and bundles, but not for host-only tests.
            val library = file("$libs/arm64-v8a/libripcord_ffi.so")
            val merge = "merge${variant.replaceFirstChar { it.uppercase() }}NativeLibs"
            tasks.matching { it.name == merge }.configureEach {
                doFirst {
                    check(library.isFile) { "Missing $library. Run ./build-native.sh --$profile from android/ first." }
                }
            }
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    val compose = platform("androidx.compose:compose-bom:2026.09.00")
    implementation(compose)
    implementation("androidx.activity:activity-compose:1.13.1")
    implementation("androidx.core:core-ktx:1.17.0")
    implementation("androidx.lifecycle:lifecycle-process:2.11.1")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.11.1")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3:1.5.0")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    implementation("org.rustls:rustls-platform-verifier:0.2.0")
    implementation("io.livekit:livekit-android:2.32.0")
    implementation("com.google.zxing:core:3.5.4")
    implementation("org.commonmark:commonmark:0.33.0")
    implementation("org.commonmark:commonmark-ext-gfm-strikethrough:0.33.0")
    implementation("androidx.media3:media3-exoplayer:1.11.2")
    implementation("androidx.media3:media3-ui:1.11.2")
    if (enableFcm) {
        implementation("com.google.firebase:firebase-messaging:25.0.0")
        implementation("org.jetbrains.kotlinx:kotlinx-coroutines-play-services:1.10.2")
    }

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.10.2")
    androidTestImplementation(compose)
    androidTestImplementation("androidx.test:runner:1.7.0")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.7.0")
    androidTestImplementation("androidx.test.ext:junit:1.3.0")
    androidTestImplementation("androidx.compose.ui:ui-test-junit4")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
}
