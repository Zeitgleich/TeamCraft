// Macrobenchmark of the app's `benchmark` build type (release code, debug key, profileable), and the
// generator of its baseline profile, which runs on `nonMinifiedRelease`.
plugins {
  alias(libs.plugins.android.test)
  alias(libs.plugins.androidx.baselineprofile)
}

android {
  namespace = "de.zeitgleich.teamcraft.macrobenchmark"
  compileSdk = 37

  defaultConfig {
    minSdk = 26
    targetSdk = 37
    testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    // The app has a push dimension: measure the Play build, the one users get.
    missingDimensionStrategy("push", "full")
  }

  compileOptions {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
  }

  targetProjectPath = ":app"
  // The app's `benchmark` build type, and the plugin's `nonMinifiedRelease` for the generator: a
  // debug build says nothing about the start.
  buildTypes {
    create("benchmark") {
      isDebuggable = true
      signingConfig = signingConfigs.getByName("debug")
      matchingFallbacks += listOf("release")
    }
  }
  experimentalProperties["android.experimental.self-instrumenting"] = true
}

baselineProfile {
  useConnectedDevices = true
}

androidComponents {
  beforeVariants(selector().all()) { it.enable = it.buildType == "benchmark" || it.buildType == "nonMinifiedRelease" }
}

dependencies {
  implementation(libs.androidx.test.junit)
  implementation(libs.androidx.benchmark.macro.junit4)
  implementation(libs.androidx.uiautomator)
}
