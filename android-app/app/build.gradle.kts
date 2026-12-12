import java.io.File
import java.io.FileInputStream
import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val signingProps = Properties().apply {
    val propsFile = File(rootProject.projectDir, "signing.properties")
    if (propsFile.exists()) {
        FileInputStream(propsFile).use { load(it) }
    }
}

val releaseKeystoreFile = File(
    rootProject.projectDir,
    System.getenv("DD_KEYSTORE_FILE") ?: signingProps.getProperty("storeFile") ?: "directdesk-release.jks"
)
val releaseStorePass = System.getenv("DD_KEYSTORE_PASS") ?: signingProps.getProperty("storePassword")
val releaseKeyAlias = System.getenv("DD_KEY_ALIAS") ?: signingProps.getProperty("keyAlias") ?: "directdesk"
val releaseKeyPass = System.getenv("DD_KEY_PASS") ?: signingProps.getProperty("keyPassword")
val hasReleaseSigning = releaseKeystoreFile.exists() &&
    !releaseStorePass.isNullOrBlank() &&
    !releaseKeyPass.isNullOrBlank()

android {
    namespace = "com.directdesk.p2p"
    compileSdk = 34

    defaultConfig {
        applicationId = "com.directdesk.p2p"
        minSdk = 26
        targetSdk = 34
        versionCode = 17
        versionName = "2.1.11-alpha"

        ndk {
            abiFilters += listOf("armeabi-v7a", "arm64-v8a", "x86_64")
        }
    }

    buildFeatures {
        buildConfig = true
    }

    signingConfigs {
        create("release") {
            if (hasReleaseSigning) {
                storeFile = releaseKeystoreFile
                storePassword = releaseStorePass
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPass
                enableV1Signing = true
                enableV2Signing = true
                enableV3Signing = true
            }
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
        }
        debug {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.13.1")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("com.google.android.material:material:1.12.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.8.1")

    // WebRTC with hardware H264/VP9 & MediaProjection support
    implementation("io.getstream:stream-webrtc-android:1.1.3")

    // WebSocket client for serverless Nostr signaling
    implementation("com.squareup.okhttp3:okhttp:4.12.0")

    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}
