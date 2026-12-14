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
        versionCode = 1
        versionName = "0.0.1-m0"
        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
        debug {
            isDebuggable = true
            isJniDebuggable = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("src/main/jniLibs")
            // Cherry-picked vendored Java (GpuiInputActivity only).
            java.srcDir(file("../../../vendor/gpui-mobile/src/android/java"))
        }
    }

    packaging {
        jniLibs {
            keepDebugSymbols += listOf("*/arm64-v8a/librustyhome.so")
        }
    }

    lint {
        abortOnError = false
        checkReleaseBuilds = false
    }
}

// No dependencies: framework APIs only. No AndroidX, no network stack.
dependencies {
}
