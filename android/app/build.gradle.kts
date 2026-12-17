import java.util.Properties

// Every commit makes a higher version, so a new APK always installs as an update.
val commitCount: Int = runCatching {
    providers.exec { commandLine("git", "rev-list", "--count", "HEAD") }.standardOutput.asText.get().trim().toInt()
}.getOrDefault(1)

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// The page is the same file the PaycheckZero server serves at /budget.
// It is copied into the APK's assets at build time, so there is one copy.
abstract class CopyBudgetPage : DefaultTask() {
    @get:InputFile
    abstract val page: RegularFileProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun copy() {
        val www = outputDir.get().dir("www").asFile
        www.mkdirs()
        page.get().asFile.copyTo(www.resolve("index.html"), overwrite = true)
    }
}

val copyBudgetPage = tasks.register<CopyBudgetPage>("copyBudgetPage") {
    page.set(rootProject.layout.projectDirectory.file("../budget-app/index.html"))
}

// Release signing: keystore.properties next to this project's settings file
// (storeFile, storePassword, keyAlias, keyPassword), or PB_KEYSTORE_* env vars.
val signing = Properties().apply {
    val f = rootProject.file("keystore.properties")
    if (f.exists()) f.inputStream().use { load(it) }
    System.getenv("PB_KEYSTORE_FILE")?.let { setProperty("storeFile", it) }
    System.getenv("PB_KEYSTORE_PASSWORD")?.let { setProperty("storePassword", it) }
    System.getenv("PB_KEY_ALIAS")?.let { setProperty("keyAlias", it) }
    System.getenv("PB_KEY_PASSWORD")?.let { setProperty("keyPassword", it) }
}

android {
    namespace = "io.github.larrydewey.paycheckbudget"
    compileSdk = 36

    defaultConfig {
        // Plaid needs this exact name under "Allowed Android package names".
        applicationId = "io.github.larrydewey.paycheckbudget"
        minSdk = 26
        targetSdk = 36
        versionCode = commitCount
        versionName = "1.0.$commitCount"
    }

    signingConfigs {
        if (signing.getProperty("storeFile") != null) {
            create("release") {
                storeFile = file(signing.getProperty("storeFile"))
                storePassword = signing.getProperty("storePassword")
                keyAlias = signing.getProperty("keyAlias")
                keyPassword = signing.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.findByName("release")
        }
        debug {
            applicationIdSuffix = ".debug"
            versionNameSuffix = "-debug"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        buildConfig = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)
    }
}

androidComponents {
    onVariants { variant ->
        variant.sources.assets?.addGeneratedSourceDirectory(copyBudgetPage, CopyBudgetPage::outputDir)
    }
}

dependencies {
    implementation("com.plaid.link:sdk-core:6.4.0")
    implementation("androidx.activity:activity-ktx:1.12.4")
    implementation("androidx.core:core-ktx:1.16.0")
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
}
