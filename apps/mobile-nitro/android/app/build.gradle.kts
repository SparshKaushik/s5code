plugins {
  id("com.android.application")
  id("org.jetbrains.kotlin.android")
  id("com.margelo.nitroui")
}

val nitroVersionName = providers.gradleProperty("s5NitroVersionName")
  .orElse(providers.environmentVariable("S5_NITRO_VERSION_NAME"))
  .orElse("1.0")
  .get()
val nitroVersionCode = providers.gradleProperty("s5NitroVersionCode")
  .orElse(providers.environmentVariable("S5_NITRO_VERSION_CODE"))
  .map { it.toInt() }
  .orElse(1)
  .get()
val releaseKeystorePath = providers.gradleProperty("s5NitroKeystorePath")
  .orElse(providers.environmentVariable("S5_NITRO_KEYSTORE_PATH"))
  .orNull
val releaseKeystorePassword = providers.environmentVariable("S5_NITRO_KEYSTORE_PASSWORD")
  .orElse("android")
  .get()
val releaseKeyAlias = providers.environmentVariable("S5_NITRO_KEY_ALIAS")
  .orElse("androiddebugkey")
  .get()
val releaseKeyPassword = providers.environmentVariable("S5_NITRO_KEY_PASSWORD")
  .orElse("android")
  .get()
// CI writes the Firebase config for published builds; without it, push stays off.
if (file("google-services.json").exists()) {
  apply(plugin = "com.google.gms.google-services")
}

android {
  namespace = "com.t3tools.nitrotrial"
  compileSdk = 36
  ndkVersion = "29.0.14206865"
  defaultConfig {
    applicationId = "club.touchtech.s5code.nitro"
    minSdk = 26
    targetSdk = 36
    versionCode = nitroVersionCode
    versionName = nitroVersionName
  }
  sourceSets["main"].jniLibs.srcDir("../../../mobile/modules/t3-terminal/android/src/main/jniLibs")
  signingConfigs {
    getByName("debug") {
      storeFile = file("debug.keystore")
      storePassword = "android"
      keyAlias = "androiddebugkey"
      keyPassword = "android"
    }
    create("release") {
      storeFile = if (!releaseKeystorePath.isNullOrBlank()) {
        file(releaseKeystorePath)
      } else {
        file("debug.keystore")
      }
      storePassword = releaseKeystorePassword
      keyAlias = releaseKeyAlias
      keyPassword = releaseKeyPassword
    }
  }
  buildTypes {
    getByName("debug") {
      signingConfig = signingConfigs.getByName("debug")
    }
    getByName("release") {
      signingConfig = signingConfigs.getByName("release")
    }
  }
}

dependencies {
  val runtime = project(":runtime")
  implementation(runtime)
}
