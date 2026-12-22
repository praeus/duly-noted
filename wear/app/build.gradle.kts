import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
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
    // The same application id as the phone app (src-tauri/gen/android), and
    // the same signing key: the Wearable Data Layer only connects the two
    // when both match.
    namespace = "org.praeus.dulynoted"
    compileSdk {
        version = release(37)
    }

    defaultConfig {
        applicationId = "org.praeus.dulynoted"
        minSdk = 30
        targetSdk = 37
        versionCode = 1
        versionName = "1.0"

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
        release {
            signingConfig = signingConfigs.findByName("release")
            optimization {
                enable = false
            }
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_11
        targetCompatibility = JavaVersion.VERSION_11
    }
    useLibrary("wear-sdk")
    buildFeatures {
        compose = true
    }
}

dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.activity.compose)
    implementation(libs.compose.foundation)
    implementation(libs.compose.material3)
    implementation(libs.compose.ui.tooling)
    implementation(libs.core.splashscreen)
    implementation(libs.play.services.wearable)
    implementation(libs.kotlinx.coroutines.play.services)
    implementation(libs.wear.input)
    implementation(libs.tiles)
    implementation(libs.protolayout)
    implementation(libs.protolayout.material3)
    implementation(libs.concurrent.futures)
    implementation(libs.ui)
    implementation(libs.ui.graphics)
    implementation(libs.ui.tooling.preview)
    implementation(libs.wear.tooling.preview)
    androidTestImplementation(platform(libs.compose.bom))
    androidTestImplementation(libs.ui.test.junit4)
    debugImplementation(libs.ui.test.manifest)
    debugImplementation(libs.ui.tooling)
}