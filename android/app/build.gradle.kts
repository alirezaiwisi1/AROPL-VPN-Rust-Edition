import java.util.Properties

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

    externalNativeBuild {
        ndkBuild {
            path = file("../hev-socks5-tunnel/Android.mk")
        }
    }

    defaultConfig {
        externalNativeBuild {
            ndkBuild {
                targets += "hev-socks5-tunnel"
                // Its version, which it would otherwise ask Git for.
                arguments += listOf("REV_ID=2.21.0", "APP_SUPPORT_FLEXIBLE_PAGE_SIZES=true")
                // The JNI entry points are compiled with the class they bind
                // to, which is why this is built here rather than copied from
                // a release: hev's binaries point at its own class name.
                cFlags += listOf("-O3", "-DPKGNAME=com/aropl/vpn", "-DCLSNAME=Tun2Socks")
            }
        }
    }

    // One APK per ABI for size, plus one carrying all three for anyone who
    // does not know which phone they have.
    splits {
        abi {
            isEnable = true
            reset()
            include("arm64-v8a", "armeabi-v7a", "x86_64")
            isUniversalApk = true
        }
    }

    signingConfigs {
        create("release") {
            val props = rootProject.file("keystore.properties")
            if (props.exists()) {
                val p = Properties()
                props.inputStream().use { p.load(it) }
                storeFile = rootProject.file(p.getProperty("storeFile"))
                storeType = p.getProperty("storeType", "PKCS12")
                storePassword = p.getProperty("storePassword")
                keyAlias = p.getProperty("keyAlias")
                keyPassword = p.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            // Signed with the project's shared key (android/keystore.properties)
            // so an update installs over the build before it. Without the key
            // the APK is left unsigned rather than the build failing.
            if (rootProject.file("keystore.properties").exists()) {
                signingConfig = signingConfigs.getByName("release")
            }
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
