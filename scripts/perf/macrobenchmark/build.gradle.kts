// Reference Macrobenchmark module — NOT wired into the build.
// See README.md in this directory and docs/PERFORMANCE.md §7 for the
// wiring checklist. When wired, this file lives at
// android/macrobenchmark/build.gradle.kts.
//
// Versions are placeholders from 2026-12-15: pin the latest stable
// androidx.benchmark / uiautomator at wiring time.
plugins {
    id("com.android.test")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "dev.rustyhome.benchmark"
    compileSdk = 35

    defaultConfig {
        minSdk = 26
        targetSdk = 35
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    buildTypes {
        // Matches the `benchmark` build type to be added to :app
        // (non-debuggable, profileable, debug-signed).
        create("benchmark") {
            isDebuggable = true // test APK itself; target app must not be
            signingConfig = signingConfigs.getByName("debug")
            matchingFallbacks += listOf("release")
        }
    }

    targetProjectPath = ":app"
    experimentalProperties["android.experimental.self-instrumenting"] = true

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    implementation("androidx.benchmark:benchmark-macro-junit4:1.3.4")
    implementation("androidx.test.ext:junit:1.2.1")
    implementation("androidx.test.uiautomator:uiautomator:2.3.0")
}
