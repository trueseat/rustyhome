plugins {
    id("com.android.application")
}

android {
    namespace = "dev.rustyhome"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.rustyhome"
        minSdk = 26
        targetSdk = 35
        // Literal version info (F-Droid checkupdates reads these, never
        // runs Gradle). Scheme: versionCode = major*10000 + minor*100
        // + patch for releases (0.2.0 -> 200, 1.0.0 -> 10000), monotonic.
        // Pre-release builds before the first signed release use small
        // codes (M1 = 2, M2 = 3); the first signed release must jump to
        // its scheme value. Release workflow fails if tag != versionName.
        // See docs/RELEASE.md.
        versionCode = 1201
        versionName = "0.12.1"
        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    // Release signing from environment only (CI secrets); the keystore
    // and passwords are never in the repo. Without the env vars the
    // release build is UNSIGNED (never debug-signed) so F-Droid-style
    // reproducible builds can sign with the developer key afterwards.
    // See docs/RELEASE.md.
    signingConfigs {
        create("release") {
            val keystorePath = System.getenv("RUSTYHOME_KEYSTORE_PATH")
            if (!keystorePath.isNullOrBlank()) {
                storeFile = file(keystorePath)
                storePassword = System.getenv("RUSTYHOME_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("RUSTYHOME_KEY_ALIAS") ?: "rustyhome"
                keyPassword = System.getenv("RUSTYHOME_KEYSTORE_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (!System.getenv("RUSTYHOME_KEYSTORE_PATH").isNullOrBlank()) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
        debug {
            isDebuggable = true
            isJniDebuggable = true
        }
    }

    buildFeatures { aidl = true }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("src/main/jniLibs")
            // Cherry-picked vendored Java (GpuiInputActivity only).
            java.srcDir(file("../../vendor/gpui-mobile/src/android/java"))
        }
    }

    packaging {
        jniLibs {
            keepDebugSymbols += listOf("*/arm64-v8a/librustyhome.so")
        }
    }

    // No dependency-info blob in the APK (reproducibility; F-Droid).
    dependenciesInfo {
        includeInApk = false
        includeInBundle = false
    }

    lint {
        abortOnError = false
        checkReleaseBuilds = false
    }
}

// No dependencies: framework APIs only. No AndroidX, no network stack.
dependencies {
}
