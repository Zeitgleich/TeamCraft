// Macrobenchmark of the app's `benchmark` build type (release code, debug key, profileable).
plugins {
  alias(libs.plugins.android.test)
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
  // The app's `benchmark` build type, nothing else: a debug build says nothing about the start.
  buildTypes {
    create("benchmark") {
      isDebuggable = true
      signingConfig = signingConfigs.getByName("debug")
      matchingFallbacks += listOf("release")
    }
  }
  experimentalProperties["android.experimental.self-instrumenting"] = true
}

androidComponents {
  beforeVariants(selector().all()) { it.enable = it.buildType == "benchmark" }
}

dependencies {
  implementation(libs.androidx.test.junit)
  implementation(libs.androidx.benchmark.macro.junit4)
  implementation(libs.androidx.uiautomator)
}
