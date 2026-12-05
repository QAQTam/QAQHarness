import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.kotlin.serialization)
    alias(libs.plugins.roborazzi) // JVM 截图回归（Robolectric 渲染，无需设备）
}

val coreAbis = listOf("arm64-v8a", "x86_64")

val signingPropsFile = rootProject.file("signing.properties")
val signingProps = Properties().apply {
    if (signingPropsFile.isFile) {
        signingPropsFile.inputStream().use { load(it) }
    }
}
val hasLocalSigning = signingPropsFile.isFile &&
    signingProps.getProperty("storeFile")?.isNotBlank() == true

android {
    signingConfigs {
        if (hasLocalSigning) {
            create("localRelease") {
                storeFile = rootProject.file(signingProps.getProperty("storeFile"))
                storePassword = signingProps.getProperty("storePassword")
                keyAlias = signingProps.getProperty("keyAlias")
                keyPassword = signingProps.getProperty("keyPassword")
                enableV1Signing = true
                enableV2Signing = true
                enableV3Signing = true
            }
        }
    }
    namespace = "com.qaqh.harness"
    compileSdk = 37
    ndkVersion = "30.0.16248370"

    defaultConfig {
        applicationId = "com.qaqh.harness"
        minSdk = 31
        targetSdk = 36
        versionCode = 4
        versionName = "4.1.0"
        ndk.abiFilters.addAll(coreAbis)
    }

    buildTypes {
        debug {
            if (hasLocalSigning) {
                signingConfig = signingConfigs.getByName("localRelease")
            }
        }
        release {
            if (hasLocalSigning) {
                signingConfig = signingConfigs.getByName("localRelease")
            }
            isMinifyEnabled = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
        }
    }
    sourceSets {
        named("main") { jniLibs.directories.clear() }
        listOf("debug", "release").forEach { profile ->
            named(profile) {
                jniLibs.directories.add(layout.buildDirectory.dir("rust-core/$profile/jniLibs").get().asFile.path)
            }
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    testOptions {
        unitTests {
            isIncludeAndroidResources = true
        }
    }
}

listOf("debug", "release").forEach { profile ->
    val variant = profile.replaceFirstChar { it.uppercaseChar() }
    val core = layout.buildDirectory.dir("rust-core/$profile/jniLibs")
    val verifyCore = tasks.register("verify${variant}RustCore") {
        doLast {
            val missing = coreAbis.flatMap { abi ->
                listOf("$abi/libqaqh_ffi.so", "$abi/libc++_shared.so")
            }.filterNot { core.get().file(it).asFile.isFile }
            check(missing.isEmpty()) {
                "Missing Rust core libraries (${missing.joinToString()}). Run ./core/build-core.sh $profile first."
            }
        }
    }
    tasks.matching { it.name == "merge${variant}JniLibFolders" }.configureEach {
        dependsOn(verifyCore)
    }
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.lifecycle.runtime.ktx)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.activity.compose)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.ui)
    implementation(libs.androidx.ui.graphics)
    implementation(libs.androidx.ui.tooling.preview)
    implementation(libs.androidx.material3)
    implementation(libs.androidx.material.icons.core)
    implementation(libs.androidx.material.icons.extended)
    implementation(libs.haze) // 玻璃材质：hazeSource 采集内容
    implementation(libs.haze.blur) // 磨砂玻璃：hazeBlur（输入栏等）
    implementation(libs.haze.blur.material3) // HazeBlurStyle.Material3 预设
    implementation(libs.haze.glass) // 液态玻璃：hazeGlass（折射/高光 shader，@ExperimentalHazeApi）
    implementation(libs.haze.glass.material3) // GlassStyle.Material3 预设
    implementation(libs.okhttp)
    implementation(libs.kotlinx.serialization.json)
    implementation(libs.kotlinx.coroutines.core)
    // UniFFI 生成绑定(ffi 包)的运行时依赖;@aar 指 Android 形态
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    implementation(libs.androidx.camera.camera2)
    implementation(libs.androidx.camera.lifecycle)
    implementation(libs.androidx.camera.view)
    implementation(libs.mlkit.barcode.scanning)
    implementation(libs.androidx.security.crypto)
    implementation(libs.androidx.biometric)
    implementation(libs.androidx.metrics.performance) // JankStats：流式渲染逐帧耗时采集（debug 门控）
    implementation(libs.markdown.renderer.core) // Markdown：sealed 文本块定稿渲染
    implementation(libs.markdown.renderer.m3)
    implementation(libs.markdown.renderer.code) // Markdown 代码块语法高亮（dev.snipme:highlights，解析在 Default 线程）
    debugImplementation(libs.androidx.ui.tooling)

    testImplementation(libs.junit)
    testImplementation(libs.kotlinx.coroutines.test)
    testImplementation(libs.mockwebserver3)
    // Roborazzi 截图回归：JVM（Robolectric）渲染 Compose，出 PNG 基线防视觉回归
    testImplementation(libs.robolectric)
    testImplementation(libs.roborazzi)
    testImplementation(libs.roborazzi.compose)
    testImplementation(libs.androidx.test.ext.junit)
    testImplementation(libs.androidx.ui.test.junit4)
    debugImplementation(libs.androidx.ui.test.manifest)
}
