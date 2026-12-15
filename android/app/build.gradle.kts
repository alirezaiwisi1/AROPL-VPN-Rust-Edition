plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.aropl.vpn"
    compileSdk = 34

    defaultConfig {
        applicationId = "com.aropl.vpn"
        // API 26 is the floor: it is the oldest release whose VpnService
        // builder has per-app routing and the platform TLS stack the app
        // relies on.
        minSdk = 26
        targetSdk = 34
        versionCode = 1
        versionName = "0.1.0"

        ndk {
            // The Rust libraries are built per ABI by cargo-ndk and copied
            // into jniLibs before Gradle runs.
            abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64")
        }
    }

    sourceSets["main"].jniLibs.srcDirs("src/main/jniLibs")

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            // Not split by ABI: one APK per ABI is produced by the build
            // script instead, which is smaller than a universal APK.
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
        // The Kotlin layer is a bridge; nothing here needs the extra code.
        freeCompilerArgs += listOf("-Xno-param-assertions", "-Xno-call-assertions")
    }

    buildFeatures {
        buildConfig = false
        compose = false
    }

    packaging {
        resources.excludes += setOf("META-INF/*.kotlin_module", "META-INF/*.version")
    }
}

dependencies {
    // No third-party runtime: the interface, the core, and the settings are
    // all Rust. AndroidX is not needed either.
}
