import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// Release signing, shared by the phone and watch apps (see "Release signing" in
// README.md). Without the properties file, release builds are unsigned.
val keystorePropertiesFile = file(
    System.getenv("DULYNOTED_KEYSTORE_PROPERTIES")?.takeIf { it.isNotBlank() }
        ?: "${System.getProperty("user.home")}/.android/dulynoted/keystore.properties"
)
val keystoreProperties = Properties().apply {
    if (keystorePropertiesFile.isFile) {
        keystorePropertiesFile.inputStream().use { load(it) }
    }
}

android {
    compileSdk = 37
    namespace = "org.praeus.dulynoted"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "org.praeus.dulynoted"
        minSdk = 24
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    signingConfigs {
        if (keystorePropertiesFile.isFile) {
            create("release") {
                // A relative storeFile is next to the properties file.
                storeFile = keystorePropertiesFile.resolveSibling(keystoreProperties.getProperty("storeFile"))
                storePassword = keystoreProperties.getProperty("storePassword")
                keyAlias = keystoreProperties.getProperty("keyAlias")
                keyPassword = keystoreProperties.getProperty("keyPassword")
            }
        }
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            signingConfig = signingConfigs.findByName("release")
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    // Notes from the watch app (WatchListenerService).
    implementation("com.google.android.gms:play-services-wearable:20.0.1")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))

// sherpa-onnx's build script downloads its prebuilt Android libraries
// (libsherpa-onnx-c-api.so, libonnxruntime.so) into the Cargo target
// directory, but only copies them into jniLibs when the target directory sits
// inside src-tauri. This workspace keeps target/ at the repository root, so
// copy them after each Rust build. (libc++_shared.so is copied by
// src-tauri/build.rs.)
val cargoTargetDir = file("../../../../target")
val jniLibsDir = file("src/main/jniLibs")
val androidAbiTriples = mapOf(
    "arm64-v8a" to "aarch64-linux-android",
    "armeabi-v7a" to "armv7-linux-androideabi",
    "x86" to "i686-linux-android",
    "x86_64" to "x86_64-linux-android",
)
tasks.matching { it.name.startsWith("rustBuild") }.configureEach {
    // Copy into locals: the configuration cache cannot serialize references
    // to the build script itself.
    val profile = if (name.endsWith("Release")) "release" else "debug"
    val targetDir = cargoTargetDir
    val jniLibs = jniLibsDir
    val abiTriples = androidAbiTriples.toMap()
    doLast {
        for ((abi, triple) in abiTriples) {
            val libs = targetDir.resolve("$triple/$profile").listFiles { f ->
                f.name == "libsherpa-onnx-c-api.so" || f.name == "libonnxruntime.so"
            } ?: continue
            for (lib in libs) {
                lib.copyTo(jniLibs.resolve("$abi/${lib.name}"), overwrite = true)
            }
        }
    }
}
